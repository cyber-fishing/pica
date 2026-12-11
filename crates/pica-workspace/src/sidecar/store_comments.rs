//! Per-document W3C comment thread methods (`.pica-comments/<device-id>/<doc-hash>.json`)
//! on [`SidecarStore`].

use std::collections::BTreeMap;

use crate::sidecar::SidecarError;
use crate::sidecar::comments::{
    CommentReply, CommentStatus, CommentThread, DocumentCommentsFile, TextQuoteSelector,
    document_comments_hash,
};
use crate::sidecar::hlc::{HlcStamp, LwwValue, now_unix_ms, sha1_hex, write_sidecar_atomic};
use crate::sidecar::store::SidecarStore;

/// Input payload for opening a new [`CommentThread`] via [`SidecarStore::add_comment`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewCommentInput {
    /// Optional explicit thread identifier (`None` auto-generates a unique ID).
    pub id: Option<String>,
    /// W3C `TextQuoteSelector` anchoring the comment in the document.
    pub selector: TextQuoteSelector,
    /// Human or agent author display name.
    pub author: String,
    /// Optional AI agent identifier (e.g. `"pica-reviewer"`).
    pub agent: Option<String>,
    /// Opening comment body text.
    pub body: String,
}

/// Input payload for appending a [`CommentReply`] via [`SidecarStore::reply_comment`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewReplyInput {
    /// Optional explicit reply identifier (`None` auto-generates a unique ID).
    pub id: Option<String>,
    /// Human or agent author display name.
    pub author: String,
    /// Optional AI agent identifier.
    pub agent: Option<String>,
    /// Reply body text.
    pub body: String,
}

impl SidecarStore {
    /// Lists all live (non-deleted) comment threads for `doc_rel_path`, merged
    /// across every device directory and sorted deterministically.
    ///
    /// # Errors
    ///
    /// Returns path validation, I/O, or JSON parse errors.
    pub fn list_comments(&self, doc_rel_path: &str) -> Result<Vec<CommentThread>, SidecarError> {
        let mut threads: Vec<CommentThread> = self
            .load_merged_comments_map(doc_rel_path)?
            .into_values()
            .filter(|thread| !thread.is_deleted())
            .collect();
        sort_threads(&mut threads);
        Ok(threads)
    }

    /// Lists every comment thread (including tombstoned threads) for `doc_rel_path`.
    ///
    /// # Errors
    ///
    /// Returns path validation, I/O, or JSON parse errors.
    pub fn list_comments_including_deleted(
        &self,
        doc_rel_path: &str,
    ) -> Result<Vec<CommentThread>, SidecarError> {
        let mut threads: Vec<CommentThread> = self
            .load_merged_comments_map(doc_rel_path)?
            .into_values()
            .collect();
        sort_threads(&mut threads);
        Ok(threads)
    }

    /// Creates a new comment thread on `doc_rel_path` and persists it in this
    /// device's `.pica-comments/<device-id>/<doc-hash>.json`.
    ///
    /// # Errors
    ///
    /// Returns path validation, serialization, or atomic I/O errors.
    pub fn add_comment(
        &mut self,
        doc_rel_path: &str,
        input: NewCommentInput,
    ) -> Result<CommentThread, SidecarError> {
        let norm = self.normalize_doc_path(doc_rel_path)?;
        let stamp = self.clock.tick_now();
        let now_ms = stamp.hlc_ms.max(now_unix_ms());
        let id = input.id.unwrap_or_else(|| {
            let seed = format!(
                "{}:{}:{}:{}:{}",
                self.device_id, stamp.hlc_ms, stamp.counter, norm, input.selector.exact
            );
            format!("cmt-{}", &sha1_hex(seed.as_bytes())[..16])
        });
        let thread = CommentThread {
            id: id.clone(),
            doc_rel_path: norm.clone(),
            selector: input.selector.normalized(),
            author: input.author,
            agent: input.agent,
            body: input.body,
            status: CommentStatus::Open,
            replies: Vec::new(),
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            created_stamp: stamp.clone(),
            status_stamp: stamp.clone(),
            selector_stamp: stamp.clone(),
            deleted: LwwValue::new(false, stamp),
        };

        self.update_own_comments_file(&norm, |file| {
            file.threads
                .entry(id)
                .and_modify(|existing| *existing = existing.clone().merge(thread.clone()))
                .or_insert_with(|| thread.clone());
        })?;
        Ok(thread)
    }

    /// Appends a reply to an existing live comment thread `thread_id`.
    ///
    /// # Errors
    ///
    /// Returns [`SidecarError::NotFound`] if `thread_id` does not exist or has
    /// been deleted, plus path/serialization/I/O errors.
    pub fn reply_comment(
        &mut self,
        doc_rel_path: &str,
        thread_id: &str,
        input: NewReplyInput,
    ) -> Result<CommentThread, SidecarError> {
        let norm = self.normalize_doc_path(doc_rel_path)?;
        let merged = self.load_merged_comments_map(&norm)?;
        let mut thread = merged
            .get(thread_id)
            .filter(|t| !t.is_deleted())
            .cloned()
            .ok_or_else(|| SidecarError::NotFound {
                id: thread_id.to_owned(),
            })?;

        self.clock.observe_now(thread.max_stamp());
        let stamp = self.clock.tick_now();
        let now_ms = stamp.hlc_ms.max(now_unix_ms());
        let reply_id = input.id.unwrap_or_else(|| {
            let seed = format!(
                "{}:{}:{}:{}:{}",
                self.device_id, stamp.hlc_ms, stamp.counter, thread_id, input.body
            );
            format!("rep-{}", &sha1_hex(seed.as_bytes())[..16])
        });
        thread.replies.push(CommentReply {
            id: reply_id,
            author: input.author,
            agent: input.agent,
            body: input.body,
            created_at_ms: now_ms,
            stamp,
        });
        thread.replies.sort_by(|a, b| {
            a.created_at_ms
                .cmp(&b.created_at_ms)
                .then_with(|| a.stamp.cmp(&b.stamp))
                .then_with(|| a.id.cmp(&b.id))
        });
        thread.updated_at_ms = thread.updated_at_ms.max(now_ms);

        self.update_own_comments_file(&norm, |file| {
            file.threads
                .entry(thread.id.clone())
                .and_modify(|existing| *existing = existing.clone().merge(thread.clone()))
                .or_insert_with(|| thread.clone());
        })?;
        Ok(thread)
    }

    /// Updates the resolution status (`Open` / `Resolved`) of `thread_id`.
    ///
    /// # Errors
    ///
    /// Returns [`SidecarError::NotFound`] if `thread_id` does not exist or has
    /// been deleted, plus path/serialization/I/O errors.
    pub fn set_comment_status(
        &mut self,
        doc_rel_path: &str,
        thread_id: &str,
        status: CommentStatus,
    ) -> Result<CommentThread, SidecarError> {
        let norm = self.normalize_doc_path(doc_rel_path)?;
        let merged = self.load_merged_comments_map(&norm)?;
        let mut thread = merged
            .get(thread_id)
            .filter(|t| !t.is_deleted())
            .cloned()
            .ok_or_else(|| SidecarError::NotFound {
                id: thread_id.to_owned(),
            })?;

        self.clock.observe_now(thread.max_stamp());
        let stamp = self.clock.tick_now();
        let now_ms = stamp.hlc_ms.max(now_unix_ms());
        thread.status = status;
        thread.status_stamp = stamp;
        thread.updated_at_ms = thread.updated_at_ms.max(now_ms);

        self.update_own_comments_file(&norm, |file| {
            file.threads
                .entry(thread.id.clone())
                .and_modify(|existing| *existing = existing.clone().merge(thread.clone()))
                .or_insert_with(|| thread.clone());
        })?;
        Ok(thread)
    }

    /// Tombstones `thread_id` so the deletion converges across all devices.
    ///
    /// # Errors
    ///
    /// Returns [`SidecarError::NotFound`] if `thread_id` does not exist, plus
    /// path/serialization/I/O errors.
    pub fn delete_comment(
        &mut self,
        doc_rel_path: &str,
        thread_id: &str,
    ) -> Result<HlcStamp, SidecarError> {
        let norm = self.normalize_doc_path(doc_rel_path)?;
        let merged = self.load_merged_comments_map(&norm)?;
        let mut thread = merged
            .get(thread_id)
            .cloned()
            .ok_or_else(|| SidecarError::NotFound {
                id: thread_id.to_owned(),
            })?;

        self.clock.observe_now(thread.max_stamp());
        let stamp = self.clock.tick_now();
        let now_ms = stamp.hlc_ms.max(now_unix_ms());
        thread.deleted = LwwValue::new(true, stamp.clone());
        thread.updated_at_ms = thread.updated_at_ms.max(now_ms);

        self.update_own_comments_file(&norm, |file| {
            file.threads
                .entry(thread.id.clone())
                .and_modify(|existing| *existing = existing.clone().merge(thread.clone()))
                .or_insert_with(|| thread.clone());
        })?;
        Ok(stamp)
    }

    fn load_merged_comments_map(
        &self,
        doc_rel_path: &str,
    ) -> Result<BTreeMap<String, CommentThread>, SidecarError> {
        let norm = self.normalize_doc_path(doc_rel_path)?;
        let file_name = format!("{}.json", document_comments_hash(&norm));
        let mut merged: BTreeMap<String, CommentThread> = BTreeMap::new();

        for device_dir in self.list_device_dirs(&self.comments_dir())? {
            let file_path = device_dir.join(&file_name);
            let Some(file) = self.read_json_if_exists::<DocumentCommentsFile>(&file_path)? else {
                continue;
            };
            if file.doc_rel_path != norm {
                continue;
            }
            for (id, thread) in file.threads {
                merged
                    .entry(id)
                    .and_modify(|existing| *existing = existing.clone().merge(thread.clone()))
                    .or_insert(thread);
            }
        }
        Ok(merged)
    }

    fn update_own_comments_file(
        &self,
        norm_doc_path: &str,
        mutate: impl FnOnce(&mut DocumentCommentsFile),
    ) -> Result<(), SidecarError> {
        let file_path = self
            .comments_dir()
            .join(&self.device_id)
            .join(format!("{}.json", document_comments_hash(norm_doc_path)));
        let mut file = self
            .read_json_if_exists::<DocumentCommentsFile>(&file_path)?
            .unwrap_or_else(|| DocumentCommentsFile::new(self.device_id.clone(), norm_doc_path));
        file.device_id.clone_from(&self.device_id);
        file.doc_rel_path = norm_doc_path.to_owned();
        file.doc_hash = document_comments_hash(norm_doc_path);
        mutate(&mut file);
        let bytes = serde_json::to_vec_pretty(&file).map_err(|err| SidecarError::InvalidData {
            path: file_path.clone(),
            reason: err.to_string(),
        })?;
        write_sidecar_atomic(&self.workspace_root, &file_path, &bytes)
    }
}

fn sort_threads(threads: &mut [CommentThread]) {
    threads.sort_by(|a, b| {
        a.created_at_ms
            .cmp(&b.created_at_ms)
            .then_with(|| a.created_stamp.cmp(&b.created_stamp))
            .then_with(|| a.id.cmp(&b.id))
    });
}
