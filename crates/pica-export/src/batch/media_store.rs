//! Thread-safe content-hash deduplicating media staging store for portable batch exports.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::Seek as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use pica_media::{MediaKind, copy_hashed, probe_reader};
use pica_workspace::AssetProvenance;
use pica_workspace::uri::encode_markdown_path;

use crate::error::ExportError;
use crate::markdown_bundle::validate_assets_dir;
use crate::pandoc::CancelToken;
use crate::portable::safe_extension;

use super::links::relative_output_href;
use super::{BatchExportRequest, BatchMediaLayout};

/// Content-addressed staging store shared across worker threads in one batch run.
pub(super) struct SharedBatchMedia<'a> {
    workspace_root: &'a Path,
    stage_root: &'a Path,
    layout: BatchMediaLayout,
    assets_dir_clean: String,
    split_by_kind: bool,
    media_base_url: Option<&'a str>,
    public_url_profile: Option<&'a str>,
    ledger_by_rel: &'a BTreeMap<String, AssetProvenance>,
    staged_cache: Mutex<HashMap<(String, PathBuf), Option<String>>>,
    copied_files: Mutex<HashSet<String>>,
    preserved_files: Mutex<HashSet<String>>,
}

impl<'a> SharedBatchMedia<'a> {
    pub(super) fn new(
        req: &'a BatchExportRequest,
        workspace_root: &'a Path,
        stage_root: &'a Path,
        ledger_by_rel: &'a BTreeMap<String, AssetProvenance>,
    ) -> Result<Self, ExportError> {
        let raw_dir = match &req.media_layout {
            BatchMediaLayout::SharedAssetsDir { dir } | BatchMediaLayout::PerNoteAssets { dir } => {
                dir.as_str()
            }
        };
        let assets_dir_clean = validate_assets_dir(raw_dir)?;
        Ok(Self {
            workspace_root,
            stage_root,
            layout: req.media_layout.clone(),
            assets_dir_clean,
            split_by_kind: req.split_media_by_kind,
            media_base_url: req.media_base_url.as_deref(),
            public_url_profile: req.public_url_profile.as_deref(),
            ledger_by_rel,
            staged_cache: Mutex::default(),
            copied_files: Mutex::default(),
            preserved_files: Mutex::default(),
        })
    }

    pub(super) fn newly_copied_count(&self) -> usize {
        self.copied_files
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    pub(super) fn record_external_asset(&self, rel: &str) {
        self.copied_files
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(rel.to_owned());
    }

    pub(super) fn preserve_existing_asset(
        &self,
        output_dir: &Path,
        asset_rel: &str,
    ) -> Result<(), ExportError> {
        let mut guard = self
            .preserved_files
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !guard.insert(asset_rel.to_owned()) {
            return Ok(());
        }
        let src = output_dir.join(asset_rel);
        let dst = self.stage_root.join(asset_rel);
        if dst.is_file() {
            return Ok(());
        }
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| ExportError::io("creating staged asset directory", e))?;
        }
        std::fs::copy(&src, &dst)
            .map_err(|e| ExportError::io("preserving incremental asset", e))?;
        Ok(())
    }

    /// Stages `real` media file and returns `(batch_relative_asset_path, link_url)`
    /// for a note written at `note_output_rel`. Returns `None` when `real` is not
    /// a recognized media file or exceeds its kind's size budget.
    pub(super) fn stage_media(
        &self,
        real: &Path,
        note_output_rel: &str,
        cancel: &CancelToken,
    ) -> Result<Option<(String, String)>, ExportError> {
        let note_dir_rel = note_output_rel.rsplit_once('/').map_or("", |(dir, _)| dir);
        let base_rel = match &self.layout {
            BatchMediaLayout::SharedAssetsDir { .. } => String::new(),
            BatchMediaLayout::PerNoteAssets { .. } => note_dir_rel.to_owned(),
        };
        let cache_key = (base_rel.clone(), real.to_path_buf());
        if let Some(cached) = self
            .staged_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&cache_key)
            .cloned()
        {
            return Ok(cached.map(|asset_rel| {
                let url = self.format_link_url(real, note_output_rel, &asset_rel);
                (asset_rel, url)
            }));
        }

        let mut file = File::open(real).map_err(|e| ExportError::io("opening media file", e))?;
        let Some(probe) =
            probe_reader(&mut file).map_err(|e| ExportError::io("probing media file", e))?
        else {
            self.staged_cache
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(cache_key, None);
            return Ok(None);
        };
        let kind = probe.kind;
        let max_bytes = kind.max_copy_bytes();
        let len = file
            .metadata()
            .map_err(|e| ExportError::io("inspecting media file", e))?
            .len();
        if len > max_bytes {
            self.staged_cache
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(cache_key, None);
            return Ok(None);
        }
        file.seek(std::io::SeekFrom::Start(0))
            .map_err(|e| ExportError::io("rewinding media file", e))?;

        let kind_subdir = match kind {
            MediaKind::Image => "images",
            MediaKind::Audio => "audio",
            MediaKind::Video => "video",
        };
        let local_sub = match (self.assets_dir_clean.as_str(), self.split_by_kind) {
            (".", false) => String::new(),
            (".", true) => kind_subdir.to_owned(),
            (dir, false) => dir.to_owned(),
            (dir, true) => format!("{dir}/{kind_subdir}"),
        };
        let rel_dir = match (base_rel.is_empty(), local_sub.is_empty()) {
            (true, true) => String::new(),
            (true, false) => local_sub,
            (false, true) => base_rel,
            (false, false) => format!("{base_rel}/{local_sub}"),
        };
        let dest_dir = if rel_dir.is_empty() {
            self.stage_root.to_path_buf()
        } else {
            self.stage_root.join(&rel_dir)
        };
        std::fs::create_dir_all(&dest_dir)
            .map_err(|e| ExportError::io("creating exported media directory", e))?;

        let mut part = tempfile::Builder::new()
            .prefix(".pica-batch-media-")
            .tempfile_in(&dest_dir)
            .map_err(|e| ExportError::io("staging exported media file", e))?;
        let copied = copy_hashed(
            &mut file,
            part.as_file_mut(),
            max_bytes,
            &|| cancel.is_cancelled(),
            &mut |_| {},
        )
        .map_err(|error| {
            if matches!(error, pica_media::CopyError::Cancelled) {
                ExportError::Cancelled
            } else {
                ExportError::io(
                    "copying media asset",
                    std::io::Error::other(format!("{error:?}")),
                )
            }
        })?;

        let ext = safe_extension(real);
        let file_name = format!("pica-{}.{ext}", &copied.digest[..32]);
        let target = dest_dir.join(&file_name);
        let asset_rel = if rel_dir.is_empty() {
            file_name
        } else {
            format!("{rel_dir}/{file_name}")
        };

        {
            let mut copied_set = self
                .copied_files
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if !target.is_file() {
                part.persist(&target)
                    .map_err(|e| ExportError::io("placing exported media file", e.error))?;
            }
            copied_set.insert(asset_rel.clone());
        }

        self.staged_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(cache_key, Some(asset_rel.clone()));
        let url = self.format_link_url(real, note_output_rel, &asset_rel);
        Ok(Some((asset_rel, url)))
    }

    fn format_link_url(&self, real: &Path, note_output_rel: &str, asset_rel: &str) -> String {
        let ledger_url = self.public_url_profile.and_then(|profile| {
            let ws_rel = real.strip_prefix(self.workspace_root).ok()?;
            let ws_rel_str = ws_rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            self.ledger_by_rel
                .get(ws_rel_str.as_str())
                .and_then(|prov| prov.public_urls.get(profile))
                .cloned()
        });
        if let Some(url) = ledger_url {
            return url;
        }
        if let Some(base) = self.media_base_url.map(str::trim).filter(|b| !b.is_empty()) {
            return format!(
                "{}/{}",
                base.trim_end_matches('/'),
                encode_markdown_path(asset_rel)
            );
        }
        relative_output_href(note_output_rel, asset_rel, true)
    }
}
