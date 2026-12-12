//! Zero-intrusion W3C `TextQuoteSelector` comment threads persisted per-device
//! under `.pica-comments/<device-id>/<doc-hash>.json` with HLC LWW merging and
//! deletion tombstones.

use std::collections::BTreeMap;
use std::ops::Range;

use pica_buffer::{Bias, BufferOffset, Rope, TextSource as _};
use serde::{Deserialize, Serialize};

use crate::sidecar::hlc::{HlcStamp, LwwValue, sha1_hex};
use crate::sidecar::relocate::{cap_prefix_chars, cap_suffix_chars};

pub use crate::sidecar::relocate::relocate_selector;

/// Schema version for `.pica-comments/<device-id>/<doc-hash>.json`.
pub const COMMENTS_FILE_VERSION: u32 = 1;
/// Maximum number of Unicode scalar characters stored in `prefix` / `suffix`.
pub const SELECTOR_CONTEXT_CHARS: usize = 32;

/// W3C Web Annotation `TextQuoteSelector` anchoring a comment thread to exact
/// quoted text plus up to 32 characters of surrounding context.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextQuoteSelector {
    /// Exact quoted text originally selected.
    pub exact: String,
    /// Up to [`SELECTOR_CONTEXT_CHARS`] characters immediately before `exact`.
    #[serde(default)]
    pub prefix: String,
    /// Up to [`SELECTOR_CONTEXT_CHARS`] characters immediately after `exact`.
    #[serde(default)]
    pub suffix: String,
    /// Optional structural CST block path hint (e.g. `"heading:Intro/p[0]"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_path: Option<String>,
}

impl TextQuoteSelector {
    /// Captures a `TextQuoteSelector` from UTF-8 byte `range` in `doc_text`.
    ///
    /// Returns `None` when `range` is empty, out of bounds, or not on UTF-8
    /// character boundaries.
    #[must_use]
    pub fn from_range(
        doc_text: &str,
        range: Range<usize>,
        block_path: Option<String>,
    ) -> Option<Self> {
        if range.is_empty()
            || range.start > range.end
            || range.end > doc_text.len()
            || !doc_text.is_char_boundary(range.start)
            || !doc_text.is_char_boundary(range.end)
        {
            return None;
        }
        let exact = doc_text.get(range.start..range.end)?.to_owned();
        let before = doc_text.get(..range.start)?;
        let after = doc_text.get(range.end..)?;
        Some(Self {
            exact,
            prefix: cap_prefix_chars(before, SELECTOR_CONTEXT_CHARS),
            suffix: cap_suffix_chars(after, SELECTOR_CONTEXT_CHARS),
            block_path,
        })
    }

    /// Captures the selected text and at most 32 Unicode scalars of context on
    /// either side. Reads only that part of the editor's rope.
    #[must_use]
    pub fn from_rope(
        text: &Rope,
        range: Range<BufferOffset>,
        block_path: Option<String>,
    ) -> Option<Self> {
        if range.is_empty() {
            return None;
        }
        text.check_range(&range).ok()?;
        const LOOKAROUND: usize = 4 * SELECTOR_CONTEXT_CHARS;
        let start = text.clip_offset(
            BufferOffset::new(range.start.get().saturating_sub(LOOKAROUND)),
            Bias::Left,
        );
        let end = text.clip_offset(
            BufferOffset::new(range.end.get().saturating_add(LOOKAROUND).min(text.len())),
            Bias::Right,
        );
        Some(Self {
            prefix: cap_prefix_chars(&text.slice(start..range.start), SELECTOR_CONTEXT_CHARS),
            suffix: cap_suffix_chars(&text.slice(range.end..end), SELECTOR_CONTEXT_CHARS),
            exact: text.slice(range).into_owned(),
            block_path,
        })
    }

    /// Returns a copy with `prefix` and `suffix` strictly capped at
    /// [`SELECTOR_CONTEXT_CHARS`] Unicode scalar characters.
    #[must_use]
    pub fn normalized(&self) -> Self {
        Self {
            exact: self.exact.clone(),
            prefix: cap_prefix_chars(&self.prefix, SELECTOR_CONTEXT_CHARS),
            suffix: cap_suffix_chars(&self.suffix, SELECTOR_CONTEXT_CHARS),
            block_path: self.block_path.clone(),
        }
    }
}

/// Resolution status of a [`CommentThread`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommentStatus {
    /// Discussion is active / unresolved.
    #[default]
    Open,
    /// Discussion has been marked resolved.
    Resolved,
}

/// One follow-up reply inside a [`CommentThread`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentReply {
    /// Stable unique reply identifier.
    pub id: String,
    /// Human or agent author display name.
    pub author: String,
    /// Optional AI agent identifier (e.g. `"pica-reviewer"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// Reply message text.
    pub body: String,
    /// Creation timestamp in Unix milliseconds.
    pub created_at_ms: u64,
    /// HLC timestamp of this reply for deterministic ordering & deduplication.
    pub stamp: HlcStamp,
}

/// One W3C-anchored comment discussion thread with field-level HLC metadata and
/// deletion tombstone support.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommentThread {
    /// Stable unique thread identifier.
    pub id: String,
    /// Normalized workspace-relative path of the commented Markdown file.
    pub doc_rel_path: String,
    /// W3C `TextQuoteSelector` anchoring this thread to document text.
    pub selector: TextQuoteSelector,
    /// Author of the opening comment.
    pub author: String,
    /// Optional AI agent identifier if opened by an agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// Opening comment body text.
    pub body: String,
    /// Current resolution state (`open` or `resolved`).
    pub status: CommentStatus,
    /// Replies in deterministic `(created_at_ms, stamp, id)` order.
    #[serde(default)]
    pub replies: Vec<CommentReply>,
    /// Thread creation timestamp in Unix milliseconds.
    pub created_at_ms: u64,
    /// Latest mutation timestamp in Unix milliseconds.
    pub updated_at_ms: u64,
    /// HLC stamp of the opening comment creation.
    pub created_stamp: HlcStamp,
    /// HLC stamp governing [`Self::status`] LWW resolution.
    pub status_stamp: HlcStamp,
    /// HLC stamp governing [`Self::selector`] LWW resolution.
    pub selector_stamp: HlcStamp,
    /// LWW deletion tombstone flag (`true` = deleted).
    pub deleted: LwwValue<bool>,
}

impl CommentThread {
    /// Returns `true` when this thread has been deleted (tombstoned).
    #[must_use]
    pub const fn is_deleted(&self) -> bool {
        self.deleted.value
    }

    /// Returns the highest HLC stamp across all fields and replies of this thread.
    #[must_use]
    pub fn max_stamp(&self) -> &HlcStamp {
        let mut max = &self.created_stamp;
        if &self.status_stamp > max {
            max = &self.status_stamp;
        }
        if &self.selector_stamp > max {
            max = &self.selector_stamp;
        }
        if &self.deleted.stamp > max {
            max = &self.deleted.stamp;
        }
        for reply in &self.replies {
            if &reply.stamp > max {
                max = &reply.stamp;
            }
        }
        max
    }

    /// Deterministically merges two replicas of the same comment thread:
    /// - `status`, `selector`, and `deleted` use HLC Last-Write-Wins;
    /// - `replies` take an OR-set union by `reply.id` so concurrent replies on
    ///   separate devices are never lost.
    #[must_use]
    pub fn merge(self, other: Self) -> Self {
        let (base_meta, other_meta) = if other.created_stamp < self.created_stamp {
            (other, self)
        } else {
            (self, other)
        };

        let (selector, selector_stamp) = if other_meta.selector_stamp > base_meta.selector_stamp {
            (other_meta.selector, other_meta.selector_stamp)
        } else {
            (base_meta.selector, base_meta.selector_stamp)
        };

        let (status, status_stamp) = if other_meta.status_stamp > base_meta.status_stamp {
            (other_meta.status, other_meta.status_stamp)
        } else {
            (base_meta.status, base_meta.status_stamp)
        };

        let deleted = base_meta.deleted.merge(other_meta.deleted);

        let mut reply_map: BTreeMap<String, CommentReply> = BTreeMap::new();
        for reply in base_meta.replies.into_iter().chain(other_meta.replies) {
            reply_map
                .entry(reply.id.clone())
                .and_modify(|existing| {
                    if reply.stamp > existing.stamp {
                        *existing = reply.clone();
                    }
                })
                .or_insert(reply);
        }
        let mut replies: Vec<CommentReply> = reply_map.into_values().collect();
        replies.sort_by(|a, b| {
            a.created_at_ms
                .cmp(&b.created_at_ms)
                .then_with(|| a.stamp.cmp(&b.stamp))
                .then_with(|| a.id.cmp(&b.id))
        });

        let updated_at_ms = base_meta
            .updated_at_ms
            .max(other_meta.updated_at_ms)
            .max(status_stamp.hlc_ms)
            .max(selector_stamp.hlc_ms)
            .max(deleted.stamp.hlc_ms)
            .max(replies.iter().map(|r| r.created_at_ms).max().unwrap_or(0));

        Self {
            id: base_meta.id,
            doc_rel_path: base_meta.doc_rel_path,
            selector,
            author: base_meta.author,
            agent: base_meta.agent,
            body: base_meta.body,
            status,
            replies,
            created_at_ms: base_meta.created_at_ms,
            updated_at_ms,
            created_stamp: base_meta.created_stamp,
            status_stamp,
            selector_stamp,
            deleted,
        }
    }
}

/// On-disk JSON file at `.pica-comments/<device-id>/<doc-hash>.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentCommentsFile {
    /// Schema version (currently [`COMMENTS_FILE_VERSION`]).
    #[serde(default = "default_comments_version")]
    pub version: u32,
    /// Device identifier that owns writes to this file.
    pub device_id: String,
    /// Normalized workspace-relative path of the commented Markdown document.
    pub doc_rel_path: String,
    /// SHA-1 hex digest of [`Self::doc_rel_path`].
    pub doc_hash: String,
    /// Comment threads keyed by thread ID.
    #[serde(default)]
    pub threads: BTreeMap<String, CommentThread>,
}

const fn default_comments_version() -> u32 {
    COMMENTS_FILE_VERSION
}

impl DocumentCommentsFile {
    /// Creates an empty per-device comment file for `doc_rel_path`.
    #[must_use]
    pub fn new(device_id: impl Into<String>, doc_rel_path: impl Into<String>) -> Self {
        let doc_rel_path = doc_rel_path.into();
        let doc_hash = document_comments_hash(&doc_rel_path);
        Self {
            version: COMMENTS_FILE_VERSION,
            device_id: device_id.into(),
            doc_rel_path,
            doc_hash,
            threads: BTreeMap::new(),
        }
    }
}

/// Computes the deterministic `<doc-hash>` filename stem (`sha1(doc_rel_path)`).
#[must_use]
pub fn document_comments_hash(doc_rel_path: &str) -> String {
    sha1_hex(doc_rel_path.as_bytes())
}

/// Result of relocating a [`TextQuoteSelector`] against current document text.
#[derive(Clone, Debug, PartialEq)]
pub enum AnchorMatch {
    /// Exact byte match of `selector.exact` found (disambiguated by context).
    Exact {
        /// UTF-8 byte range inside the document.
        range: Range<usize>,
    },
    /// Approximate match found after minor edits or text shifts.
    Fuzzy {
        /// UTF-8 byte range inside the document.
        range: Range<usize>,
        /// Confidence score in `0.0..=1.0`.
        score: f32,
    },
    /// Quote could not be confidently relocated; thread data remains preserved.
    Orphaned,
}

impl AnchorMatch {
    /// Returns the relocated UTF-8 byte range when anchored (`Exact` or `Fuzzy`).
    #[must_use]
    pub fn range(&self) -> Option<Range<usize>> {
        match self {
            Self::Exact { range } | Self::Fuzzy { range, .. } => Some(range.clone()),
            Self::Orphaned => None,
        }
    }
}

/// A live [`CommentThread`] paired with its relocated [`AnchorMatch`].
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedCommentThread {
    /// Merged comment thread.
    pub thread: CommentThread,
    /// Relocated anchor inside the current document text.
    pub anchor: AnchorMatch,
}
