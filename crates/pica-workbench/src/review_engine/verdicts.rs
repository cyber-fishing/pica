//! Revision-pinned review verdicts with automatic content-change invalidation.
//!
//! Every `Approved` or `Dismissed` verdict is pinned to the exact document
//! content fingerprint (SHA-256) and optional revision / hunk fingerprint that
//! the reviewer inspected. Modifying even 1 byte of the document automatically
//! invalidates the stored verdict back to an effective `Pending` state.

use std::collections::BTreeMap;
use std::path::Path;

use crate::plugin_security::sha256_hex;

use super::risk::normalize_workspace_path;
use super::verdict_json::{decode_verdicts, encode_verdicts};

/// Schema version for persisted verdict store JSON files.
pub const VERDICT_STORE_SCHEMA_VERSION: u32 = 1;

/// Human review decision for a document or change set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ReviewVerdict {
    /// Awaiting review (or invalidated by a subsequent edit).
    #[default]
    Pending,
    /// Reviewer accepted / confirmed the exact pinned content.
    Approved,
    /// Reviewer explicitly dismissed / ignored the exact pinned content.
    Dismissed,
}

impl ReviewVerdict {
    /// Canonical lowercase representation used for persistence and UI tags.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Dismissed => "dismissed",
        }
    }

    /// Parses a canonical verdict string.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "pending" => Some(Self::Pending),
            "approved" => Some(Self::Approved),
            "dismissed" => Some(Self::Dismissed),
            _ => None,
        }
    }

    /// Returns `true` when this verdict represents a completed decision (`Approved` or `Dismissed`).
    #[must_use]
    pub const fn is_decided(self) -> bool {
        !matches!(self, Self::Pending)
    }
}

/// Cryptographic & revision anchor binding a [`ReviewVerdict`] to an exact document snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct VerdictPin {
    /// Normalized workspace-relative document path.
    pub doc_path: String,
    /// Content fingerprint (typically lowercase SHA-256 hex via [`content_fingerprint`]).
    pub content_fingerprint: String,
    /// Optional opaque document revision number observed at review time.
    pub revision: Option<u64>,
    /// Optional hunk-level fingerprint (e.g. CST block ref or diff hash).
    pub hunk_fingerprint: Option<String>,
}

impl VerdictPin {
    /// Constructs a [`VerdictPin`] from normalized path, fingerprint, and optional metadata.
    #[must_use]
    pub fn new(
        doc_path: impl AsRef<str>,
        content_fingerprint: impl Into<String>,
        revision: Option<u64>,
        hunk_fingerprint: Option<String>,
    ) -> Self {
        Self {
            doc_path: normalize_workspace_path(doc_path.as_ref()),
            content_fingerprint: content_fingerprint.into(),
            revision,
            hunk_fingerprint,
        }
    }

    /// Convenience constructor computing [`content_fingerprint`] directly from `content`.
    #[must_use]
    pub fn for_content(
        doc_path: impl AsRef<str>,
        content: &str,
        revision: Option<u64>,
        hunk_fingerprint: Option<String>,
    ) -> Self {
        Self::new(
            doc_path,
            content_fingerprint(content),
            revision,
            hunk_fingerprint,
        )
    }
}

/// Stored verdict entry persisted inside [`VerdictStore`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerdictRecord {
    /// Exact content/revision anchor the verdict applies to.
    pub pin: VerdictPin,
    /// Recorded reviewer decision.
    pub verdict: ReviewVerdict,
    /// Epoch timestamp in milliseconds when the verdict was recorded (`0` if unset).
    pub recorded_at_ms: u64,
    /// Optional display label for who recorded the verdict (e.g. `"Human"`).
    pub actor: Option<String>,
    /// Optional short reviewer rationale.
    pub note: Option<String>,
}

/// Reason a previously recorded verdict was automatically invalidated.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VerdictInvalidation {
    /// The document's content fingerprint changed since the verdict was recorded.
    ContentChanged,
    /// The document's revision number diverged from the pinned revision.
    RevisionChanged,
    /// The target hunk fingerprint diverged from the pinned hunk fingerprint.
    HunkChanged,
}

impl VerdictInvalidation {
    /// Stable lowercase identifier for telemetry and UI notices.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ContentChanged => "content_changed",
            Self::RevisionChanged => "revision_changed",
            Self::HunkChanged => "hunk_changed",
        }
    }
}

/// Result of evaluating a document's current content/revision against [`VerdictStore`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EffectiveVerdict {
    /// No verdict has been recorded yet (or the recorded verdict was `Pending`).
    Pending,
    /// The stored verdict still matches the current fingerprint and revision.
    Active {
        /// Valid pinned decision (`Approved` or `Dismissed`).
        verdict: ReviewVerdict,
        /// The matching [`VerdictPin`].
        pin: VerdictPin,
    },
    /// A previous verdict existed, but the document changed since it was recorded.
    /// The effective state is back to `Pending` until re-reviewed.
    Invalidated {
        /// Previously recorded decision (`Approved` or `Dismissed`).
        previous: ReviewVerdict,
        /// Why the prior decision no longer applies.
        reason: VerdictInvalidation,
        /// The stale pin that failed validation.
        previous_pin: VerdictPin,
    },
}

impl EffectiveVerdict {
    /// Returns the effective [`ReviewVerdict`], collapsing [`Self::Invalidated`]
    /// back into [`ReviewVerdict::Pending`].
    #[must_use]
    pub const fn as_verdict(&self) -> ReviewVerdict {
        match self {
            Self::Pending | Self::Invalidated { .. } => ReviewVerdict::Pending,
            Self::Active { verdict, .. } => *verdict,
        }
    }

    /// Returns `true` when the item needs review (`Pending` or `Invalidated`).
    #[must_use]
    pub const fn is_pending(&self) -> bool {
        matches!(self.as_verdict(), ReviewVerdict::Pending)
    }

    /// Returns `true` when a prior verdict was automatically invalidated by a newer edit.
    #[must_use]
    pub const fn is_invalidated(&self) -> bool {
        matches!(self, Self::Invalidated { .. })
    }
}

/// Errors raised when parsing, loading, or saving a [`VerdictStore`].
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum VerdictStoreError {
    /// JSON parsing or budget validation failed.
    #[error("invalid verdict store JSON: {0}")]
    InvalidJson(String),
    /// Schema version is unsupported by this build.
    #[error("unsupported verdict store schema version {0}")]
    UnsupportedSchema(u64),
    /// Filesystem read or atomic write failed.
    #[error("verdict store I/O error: {0}")]
    Io(String),
}

/// Computes a deterministic SHA-256 hex fingerprint for UTF-8 document text.
#[must_use]
pub fn content_fingerprint(content: &str) -> String {
    fingerprint_bytes(content.as_bytes())
}

/// Computes a deterministic SHA-256 hex fingerprint for raw bytes.
#[must_use]
pub fn fingerprint_bytes(bytes: &[u8]) -> String {
    sha256_hex(bytes)
}

/// In-memory and deterministically persistable store of revision-pinned review verdicts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VerdictStore {
    records: BTreeMap<String, VerdictRecord>,
}

impl VerdictStore {
    /// Creates an empty [`VerdictStore`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            records: BTreeMap::new(),
        }
    }

    /// Number of stored verdict entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// Returns `true` when no verdicts are stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Read-only view of all stored verdict records keyed by normalized document path.
    #[must_use]
    pub fn records(&self) -> &BTreeMap<String, VerdictRecord> {
        &self.records
    }

    /// Looks up the raw stored verdict record for `doc_path` without checking freshness.
    #[must_use]
    pub fn get(&self, doc_path: &str) -> Option<&VerdictRecord> {
        let key = normalize_workspace_path(doc_path);
        self.records.get(&key)
    }

    /// Records a [`ReviewVerdict`] pinned to `pin` (timestamp `0`, no actor/note metadata).
    pub fn record_verdict(&mut self, pin: VerdictPin, verdict: ReviewVerdict) {
        self.record_verdict_with_meta(pin, verdict, 0, None, None);
    }

    /// Records a [`ReviewVerdict`] pinned to `pin` with explicit timestamp, actor, and note.
    pub fn record_verdict_with_meta(
        &mut self,
        mut pin: VerdictPin,
        verdict: ReviewVerdict,
        recorded_at_ms: u64,
        actor: Option<String>,
        note: Option<String>,
    ) {
        pin.doc_path = normalize_workspace_path(&pin.doc_path);
        let key = pin.doc_path.clone();
        self.records.insert(
            key,
            VerdictRecord {
                pin,
                verdict,
                recorded_at_ms,
                actor,
                note,
            },
        );
    }

    /// Removes any stored verdict for `doc_path`.
    pub fn remove(&mut self, doc_path: &str) -> Option<VerdictRecord> {
        let key = normalize_workspace_path(doc_path);
        self.records.remove(&key)
    }

    /// Removes every stored verdict.
    pub fn clear(&mut self) {
        self.records.clear();
    }

    /// Evaluates the effective verdict for `doc_path` against `current_fingerprint`
    /// and `current_revision`.
    ///
    /// Whenever `current_fingerprint` or `current_revision` diverges from the pinned
    /// verdict, automatically returns [`EffectiveVerdict::Invalidated`] (effectively
    /// `Pending` again).
    #[must_use]
    pub fn effective_verdict(
        &self,
        doc_path: &str,
        current_fingerprint: &str,
        current_revision: Option<u64>,
    ) -> EffectiveVerdict {
        self.effective_verdict_with_hunk(doc_path, current_fingerprint, current_revision, None)
    }

    /// Evaluates the effective verdict including optional hunk-level fingerprint validation.
    #[must_use]
    pub fn effective_verdict_with_hunk(
        &self,
        doc_path: &str,
        current_fingerprint: &str,
        current_revision: Option<u64>,
        current_hunk_fingerprint: Option<&str>,
    ) -> EffectiveVerdict {
        let key = normalize_workspace_path(doc_path);
        let Some(record) = self.records.get(&key) else {
            return EffectiveVerdict::Pending;
        };
        if !record.verdict.is_decided() {
            return EffectiveVerdict::Pending;
        }
        if let Some(reason) = detect_invalidation(
            &record.pin,
            current_fingerprint,
            current_revision,
            current_hunk_fingerprint,
        ) {
            return EffectiveVerdict::Invalidated {
                previous: record.verdict,
                reason,
                previous_pin: record.pin.clone(),
            };
        }
        EffectiveVerdict::Active {
            verdict: record.verdict,
            pin: record.pin.clone(),
        }
    }

    /// Evaluates the effective verdict for `doc_path` and removes the stored entry if
    /// it was invalidated, keeping the store tidy.
    pub fn refresh_verdict(
        &mut self,
        doc_path: &str,
        current_fingerprint: &str,
        current_revision: Option<u64>,
    ) -> EffectiveVerdict {
        let result = self.effective_verdict(doc_path, current_fingerprint, current_revision);
        if result.is_invalidated() {
            self.remove(doc_path);
        }
        result
    }

    /// Removes all stored entries that are either absent from `current_state` or whose
    /// current `(fingerprint, revision)` invalidates the pinned verdict.
    ///
    /// Returns the sorted list of pruned document paths.
    pub fn prune_stale<F>(&mut self, mut current_state: F) -> Vec<String>
    where
        F: FnMut(&str) -> Option<(String, Option<u64>)>,
    {
        let mut stale = Vec::new();
        for (doc_path, record) in &self.records {
            let keep = match current_state(doc_path) {
                Some((fp, rev)) => {
                    record.verdict.is_decided()
                        && detect_invalidation(&record.pin, &fp, rev, None).is_none()
                }
                None => false,
            };
            if !keep {
                stale.push(doc_path.clone());
            }
        }
        for path in &stale {
            self.records.remove(path);
        }
        stale
    }

    /// Serializes the store into deterministic, pretty-printed RFC 8259 JSON.
    #[must_use]
    pub fn to_json_string(&self) -> String {
        encode_verdicts(&self.records)
    }

    /// Deserializes a [`VerdictStore`] from JSON produced by [`Self::to_json_string`].
    ///
    /// # Errors
    ///
    /// Returns [`VerdictStoreError`] on malformed JSON, budget breach, or schema mismatch.
    pub fn from_json_str(raw: &str) -> Result<Self, VerdictStoreError> {
        Ok(Self {
            records: decode_verdicts(raw)?,
        })
    }

    /// Loads a [`VerdictStore`] from `path`, returning an empty store when `path` does not exist.
    ///
    /// # Errors
    ///
    /// Returns [`VerdictStoreError`] if the file cannot be read or contains invalid JSON.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, VerdictStoreError> {
        let path = path.as_ref();
        let raw = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Self::new()),
            Err(err) => {
                return Err(VerdictStoreError::Io(format!(
                    "cannot read {}: {err}",
                    path.display()
                )));
            }
        };
        Self::from_json_str(&raw)
    }

    /// Atomically persists the store to `path` via [`pica_settings::write_atomic`].
    ///
    /// # Errors
    ///
    /// Returns [`VerdictStoreError::Io`] if writing fails.
    pub fn save(&self, path: impl AsRef<Path>) -> Result<(), VerdictStoreError> {
        let path = path.as_ref();
        let encoded = self.to_json_string();
        pica_settings::write_atomic(path, encoded.as_bytes())
            .map_err(|err| VerdictStoreError::Io(err.to_string()))
    }
}

fn detect_invalidation(
    pin: &VerdictPin,
    current_fingerprint: &str,
    current_revision: Option<u64>,
    current_hunk_fingerprint: Option<&str>,
) -> Option<VerdictInvalidation> {
    if pin.content_fingerprint != current_fingerprint {
        return Some(VerdictInvalidation::ContentChanged);
    }
    if let (Some(pinned_rev), Some(cur_rev)) = (pin.revision, current_revision)
        && pinned_rev != cur_rev
    {
        return Some(VerdictInvalidation::RevisionChanged);
    }
    if let (Some(pinned_hunk), Some(cur_hunk)) =
        (pin.hunk_fingerprint.as_deref(), current_hunk_fingerprint)
        && pinned_hunk != cur_hunk
    {
        return Some(VerdictInvalidation::HunkChanged);
    }
    None
}
