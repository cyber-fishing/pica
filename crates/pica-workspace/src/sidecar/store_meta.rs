//! Presentation metadata (`.pica-meta/<device-id>/<00..3f>.json`) methods on
//! [`SidecarStore`].

use pica_markdown::{DialectFlags, SyntaxTree};

use crate::sidecar::SidecarError;
use crate::sidecar::fingerprint::PresentationIndex;
use crate::sidecar::hlc::{HlcStamp, LwwEntry, shard_file_name, write_sidecar_atomic};
use crate::sidecar::presentation::{
    BlockPresentation, BookmarkRecord, DocumentPresentationRecord, MetaShardFile,
    PruneStalePresentationReport, TablePresentation,
};
use crate::sidecar::store::SidecarStore;

impl SidecarStore {
    /// Loads and deterministically merges all devices' presentation metadata
    /// for `doc_rel_path`.
    ///
    /// # Errors
    ///
    /// Returns path validation, I/O, or JSON parse errors.
    pub fn get_document_presentation(
        &self,
        doc_rel_path: &str,
    ) -> Result<DocumentPresentationRecord, SidecarError> {
        let norm = self.normalize_doc_path(doc_rel_path)?;
        let shard_name = shard_file_name(&norm);
        let mut merged = DocumentPresentationRecord::default();

        for device_dir in self.list_device_dirs(&self.meta_dir())? {
            let shard_path = device_dir.join(&shard_name);
            let Some(shard) = self.read_json_if_exists::<MetaShardFile>(&shard_path)? else {
                continue;
            };
            if let Some(record) = shard.documents.get(&norm) {
                merged.merge_in_place(record.clone());
            }
        }
        Ok(merged)
    }

    /// Reads the merged live [`TablePresentation`] for `(doc_rel_path, table_key)`.
    ///
    /// # Errors
    ///
    /// Returns path validation, I/O, or JSON parse errors.
    pub fn get_table_presentation(
        &self,
        doc_rel_path: &str,
        table_key: &str,
    ) -> Result<Option<TablePresentation>, SidecarError> {
        let record = self.get_document_presentation(doc_rel_path)?;
        Ok(record.live_table(table_key).cloned())
    }

    /// Persists `presentation` for `(doc_rel_path, table_key)` in this device's
    /// shard using a causally advancing HLC stamp.
    ///
    /// # Errors
    ///
    /// Returns path validation, serialization, or atomic I/O errors.
    pub fn set_table_presentation(
        &mut self,
        doc_rel_path: &str,
        table_key: impl Into<String>,
        presentation: TablePresentation,
    ) -> Result<HlcStamp, SidecarError> {
        let norm = self.normalize_doc_path(doc_rel_path)?;
        let table_key = table_key.into();
        let merged = self.get_document_presentation(&norm)?;
        if let Some(existing) = merged.tables.get(&table_key) {
            self.clock.observe_now(&existing.stamp);
        }
        let stamp = self.clock.tick_now();
        self.update_own_meta_shard(&norm, |record| {
            record
                .tables
                .insert(table_key, LwwEntry::live(presentation, stamp.clone()));
        })?;
        Ok(stamp)
    }

    /// Tombstones `(doc_rel_path, table_key)` in this device's shard so the
    /// deletion propagates deterministically across devices.
    ///
    /// # Errors
    ///
    /// Returns path validation, serialization, or atomic I/O errors.
    pub fn delete_table_presentation(
        &mut self,
        doc_rel_path: &str,
        table_key: &str,
    ) -> Result<HlcStamp, SidecarError> {
        let norm = self.normalize_doc_path(doc_rel_path)?;
        let merged = self.get_document_presentation(&norm)?;
        if let Some(existing) = merged.tables.get(table_key) {
            self.clock.observe_now(&existing.stamp);
        }
        let stamp = self.clock.tick_now();
        self.update_own_meta_shard(&norm, |record| {
            record
                .tables
                .insert(table_key.to_owned(), LwwEntry::tombstone(stamp.clone()));
        })?;
        Ok(stamp)
    }

    /// Reads the merged live [`BlockPresentation`] for `(doc_rel_path, fold_key)`.
    ///
    /// # Errors
    ///
    /// Returns path validation, I/O, or JSON parse errors.
    pub fn get_block_presentation(
        &self,
        doc_rel_path: &str,
        fold_key: &str,
    ) -> Result<Option<BlockPresentation>, SidecarError> {
        let record = self.get_document_presentation(doc_rel_path)?;
        Ok(record.live_block(fold_key).cloned())
    }

    /// Persists `presentation` for `(doc_rel_path, fold_key)` in this device's
    /// shard using a causally advancing HLC stamp.
    ///
    /// # Errors
    ///
    /// Returns path validation, serialization, or atomic I/O errors.
    pub fn set_block_presentation(
        &mut self,
        doc_rel_path: &str,
        fold_key: impl Into<String>,
        presentation: BlockPresentation,
    ) -> Result<HlcStamp, SidecarError> {
        let norm = self.normalize_doc_path(doc_rel_path)?;
        let fold_key = fold_key.into();
        let merged = self.get_document_presentation(&norm)?;
        if let Some(existing) = merged.blocks.get(&fold_key) {
            self.clock.observe_now(&existing.stamp);
        }
        let stamp = self.clock.tick_now();
        self.update_own_meta_shard(&norm, |record| {
            record
                .blocks
                .insert(fold_key, LwwEntry::live(presentation, stamp.clone()));
        })?;
        Ok(stamp)
    }

    /// Tombstones `(doc_rel_path, fold_key)` in this device's shard.
    ///
    /// # Errors
    ///
    /// Returns path validation, serialization, or atomic I/O errors.
    pub fn delete_block_presentation(
        &mut self,
        doc_rel_path: &str,
        fold_key: &str,
    ) -> Result<HlcStamp, SidecarError> {
        let norm = self.normalize_doc_path(doc_rel_path)?;
        let merged = self.get_document_presentation(&norm)?;
        if let Some(existing) = merged.blocks.get(fold_key) {
            self.clock.observe_now(&existing.stamp);
        }
        let stamp = self.clock.tick_now();
        self.update_own_meta_shard(&norm, |record| {
            record
                .blocks
                .insert(fold_key.to_owned(), LwwEntry::tombstone(stamp.clone()));
        })?;
        Ok(stamp)
    }

    /// Persists a per-line reading [`BookmarkRecord`] in this device's shard
    /// using a causally advancing HLC stamp without touching `.md` bytes.
    ///
    /// # Errors
    ///
    /// Returns path validation, serialization, or atomic I/O errors.
    pub fn set_bookmark(
        &mut self,
        doc_rel_path: &str,
        bookmark: BookmarkRecord,
    ) -> Result<HlcStamp, SidecarError> {
        let norm = self.normalize_doc_path(doc_rel_path)?;
        let merged = self.get_document_presentation(&norm)?;
        if let Some(existing) = merged.bookmarks.get(&bookmark.id) {
            self.clock.observe_now(&existing.stamp);
        }
        let stamp = self.clock.tick_now();
        let id = bookmark.id.clone();
        self.update_own_meta_shard(&norm, |record| {
            record
                .bookmarks
                .insert(id, LwwEntry::live(bookmark, stamp.clone()));
        })?;
        Ok(stamp)
    }

    /// Tombstones `(doc_rel_path, bookmark_id)` in this device's shard.
    ///
    /// # Errors
    ///
    /// Returns path validation, serialization, or atomic I/O errors.
    pub fn delete_bookmark(
        &mut self,
        doc_rel_path: &str,
        bookmark_id: &str,
    ) -> Result<HlcStamp, SidecarError> {
        let norm = self.normalize_doc_path(doc_rel_path)?;
        let merged = self.get_document_presentation(&norm)?;
        if let Some(existing) = merged.bookmarks.get(bookmark_id) {
            self.clock.observe_now(&existing.stamp);
        }
        let stamp = self.clock.tick_now();
        self.update_own_meta_shard(&norm, |record| {
            record
                .bookmarks
                .insert(bookmark_id.to_owned(), LwwEntry::tombstone(stamp.clone()));
        })?;
        Ok(stamp)
    }

    /// Tombstones all live bookmarks for `doc_rel_path`, returning the count removed.
    ///
    /// # Errors
    ///
    /// Returns path validation, serialization, or atomic I/O errors.
    pub fn clear_bookmarks(&mut self, doc_rel_path: &str) -> Result<usize, SidecarError> {
        let norm = self.normalize_doc_path(doc_rel_path)?;
        let merged = self.get_document_presentation(&norm)?;
        let live_ids: Vec<String> = merged
            .bookmarks
            .iter()
            .filter_map(|(id, entry)| entry.as_live().map(|_| id.clone()))
            .collect();
        if live_ids.is_empty() {
            return Ok(0);
        }
        for id in &live_ids {
            if let Some(existing) = merged.bookmarks.get(id) {
                self.clock.observe_now(&existing.stamp);
            }
        }
        let stamp = self.clock.tick_now();
        let count = live_ids.len();
        self.update_own_meta_shard(&norm, |record| {
            for id in live_ids {
                record
                    .bookmarks
                    .insert(id, LwwEntry::tombstone(stamp.clone()));
            }
        })?;
        Ok(count)
    }

    /// Tombstones any live presentation keys for `doc_rel_path` that no longer
    /// match any CST fingerprint in `doc_text`.
    ///
    /// # Errors
    ///
    /// Returns path validation, serialization, or atomic I/O errors.
    pub fn prune_stale_presentation(
        &mut self,
        doc_rel_path: &str,
        doc_text: &str,
    ) -> Result<PruneStalePresentationReport, SidecarError> {
        let tree = SyntaxTree::parse(doc_text, DialectFlags::pica());
        self.prune_stale_presentation_in_tree(doc_rel_path, &tree, doc_text)
    }

    /// Prunes stale overlays against an existing immutable syntax snapshot.
    /// Callers must supply the exact source used to parse the tree.
    ///
    /// # Errors
    ///
    /// Returns path validation, serialization, or atomic I/O errors.
    pub fn prune_stale_presentation_in_tree(
        &mut self,
        doc_rel_path: &str,
        tree: &SyntaxTree,
        source: &(impl pica_buffer::TextSource + ?Sized),
    ) -> Result<PruneStalePresentationReport, SidecarError> {
        let norm = self.normalize_doc_path(doc_rel_path)?;
        let merged = self.get_document_presentation(&norm)?;
        if merged.tables.values().all(LwwEntry::is_deleted)
            && merged.blocks.values().all(LwwEntry::is_deleted)
        {
            return Ok(PruneStalePresentationReport::default());
        }
        let mut index = PresentationIndex::default();
        index.update(tree, source);
        let resolved = index.resolve(&merged);
        if !resolved.has_stale_keys() {
            return Ok(PruneStalePresentationReport::default());
        }

        for key in &resolved.stale_table_keys {
            if let Some(entry) = merged.tables.get(key) {
                self.clock.observe_now(&entry.stamp);
            }
        }
        for key in &resolved.stale_fold_keys {
            if let Some(entry) = merged.blocks.get(key) {
                self.clock.observe_now(&entry.stamp);
            }
        }

        let stale_tables = resolved.stale_table_keys;
        let stale_folds = resolved.stale_fold_keys;
        let mut table_stamps = Vec::with_capacity(stale_tables.len());
        for _ in &stale_tables {
            table_stamps.push(self.clock.tick_now());
        }
        let mut fold_stamps = Vec::with_capacity(stale_folds.len());
        for _ in &stale_folds {
            fold_stamps.push(self.clock.tick_now());
        }

        self.update_own_meta_shard(&norm, |record| {
            for (key, stamp) in stale_tables.iter().zip(table_stamps) {
                record
                    .tables
                    .insert(key.clone(), LwwEntry::tombstone(stamp));
            }
            for (key, stamp) in stale_folds.iter().zip(fold_stamps) {
                record
                    .blocks
                    .insert(key.clone(), LwwEntry::tombstone(stamp));
            }
        })?;

        Ok(PruneStalePresentationReport {
            pruned_table_keys: stale_tables,
            pruned_fold_keys: stale_folds,
        })
    }

    fn update_own_meta_shard(
        &self,
        norm_doc_path: &str,
        mutate: impl FnOnce(&mut DocumentPresentationRecord),
    ) -> Result<(), SidecarError> {
        let shard_path = self
            .meta_dir()
            .join(&self.device_id)
            .join(shard_file_name(norm_doc_path));
        let mut shard = self
            .read_json_if_exists::<MetaShardFile>(&shard_path)?
            .unwrap_or_else(|| MetaShardFile::new(self.device_id.clone()));
        shard.device_id.clone_from(&self.device_id);
        let entry = shard.documents.entry(norm_doc_path.to_owned()).or_default();
        mutate(entry);
        let bytes = serde_json::to_vec_pretty(&shard).map_err(|err| SidecarError::InvalidData {
            path: shard_path.clone(),
            reason: err.to_string(),
        })?;
        write_sidecar_atomic(&self.workspace_root, &shard_path, &bytes)
    }
}
