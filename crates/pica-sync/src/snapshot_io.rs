//! Lightweight snapshot summaries and streaming zero-`Vec` JSON readers.
//!
//! Full [`SnapshotManifest`] payloads can contain hundreds of thousands of
//! [`crate::SnapshotEntry`] records. UI listing, snapshot counting, and GC live-set
//! collection only need summary metadata or blob hashes, so these readers parse
//! serialized manifests in a single streaming pass without allocating
//! `Vec<SnapshotEntry>` or per-entry path strings.

use std::collections::BTreeSet;
use std::fmt;
use std::mem::size_of;

use serde::de::{self, DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};

use crate::backend::SyncBackend;
use crate::crypto::EncryptionKey;
use crate::engine_helpers::{SNAPSHOTS_PREFIX, snapshot_object_key};
use crate::error::{SyncError, SyncResult};
use crate::model::{EntryKind, SnapshotManifest};

/// Lightweight metadata summary of one snapshot manifest (`snapshots/<id>.json`)
/// without retaining its per-file `entries` vector.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotSummary {
    /// Lexicographically sortable snapshot ID (`YYYYMMDDTHHMMSSmmmZ-<short_hash>`).
    pub id: String,
    /// Unix creation timestamp (seconds).
    pub created_at_secs: u64,
    /// Unix creation timestamp (milliseconds, used for exact ordering within one second).
    #[serde(default)]
    pub created_at_ms: u64,
    /// Device hostname or label that created this snapshot.
    pub device: String,
    /// Optional human-readable note (e.g. `"Auto backup"` or user message).
    pub note: String,
    /// Immediate parent snapshot ID, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    /// Total number of tracked files in this snapshot.
    pub total_files: usize,
    /// Number of Markdown files in this snapshot.
    pub markdown_count: usize,
    /// Number of media files (Image + Video + Audio + PDF) in this snapshot.
    pub media_count: usize,
    /// Sum of plaintext byte sizes across all entries.
    pub total_bytes: u64,
    /// Count of distinct content blobs referenced by all entries.
    pub unique_blobs: usize,
}

impl SnapshotSummary {
    /// Derives a lightweight summary from an already-loaded [`SnapshotManifest`].
    #[must_use]
    pub fn from_manifest(manifest: &SnapshotManifest) -> Self {
        Self {
            id: manifest.id.clone(),
            created_at_secs: manifest.created_at_secs,
            created_at_ms: manifest.created_at_ms,
            device: manifest.device.clone(),
            note: manifest.note.clone(),
            parent_id: manifest.parent_id.clone(),
            total_files: manifest.entries.len(),
            markdown_count: manifest.markdown_count(),
            media_count: manifest.media_count(),
            total_bytes: manifest.total_bytes,
            unique_blobs: manifest.unique_blobs,
        }
    }

    /// Returns the millisecond creation timestamp used for newest-first sorting.
    #[must_use]
    pub fn timestamp_ms(&self) -> u64 {
        if self.created_at_ms > 0 {
            self.created_at_ms
        } else {
            self.created_at_secs.saturating_mul(1000)
        }
    }

    /// Estimates resident bytes retained by this summary (inline struct + String capacities).
    #[must_use]
    pub fn estimated_heap_bytes(&self) -> usize {
        size_of::<Self>()
            .saturating_add(self.id.capacity())
            .saturating_add(self.device.capacity())
            .saturating_add(self.note.capacity())
            .saturating_add(self.parent_id.as_ref().map_or(0, String::capacity))
    }
}

/// Extracts the snapshot ID from a `snapshots/<id>.json` object key.
#[must_use]
pub(crate) fn snapshot_id_from_key(key: &str) -> Option<&str> {
    key.strip_prefix(SNAPSHOTS_PREFIX)?.strip_suffix(".json")
}

/// Returns `true` when `key` follows the canonical monotonic format
/// `snapshots/YYYYMMDDTHHMMSSmmmZ-<nonempty>.json`.
#[must_use]
pub(crate) fn is_canonical_snapshot_key(key: &str) -> bool {
    let Some(id) = snapshot_id_from_key(key) else {
        return false;
    };
    let b = id.as_bytes();
    b.len() > 20
        && b[0..8].iter().all(u8::is_ascii_digit)
        && b[8] == b'T'
        && b[9..18].iter().all(u8::is_ascii_digit)
        && b[18] == b'Z'
        && b[19] == b'-'
}

/// Streams a serialized [`SnapshotManifest`] JSON payload into a [`SnapshotSummary`]
/// without allocating `Vec<SnapshotEntry>`, `path`, or `sha256` buffers.
pub(crate) fn parse_snapshot_summary(bytes: &[u8]) -> Result<SnapshotSummary, serde_json::Error> {
    let mut de = serde_json::Deserializer::from_slice(bytes);
    let summary = de.deserialize_map(SummaryVisitor)?;
    de.end()?;
    Ok(summary)
}

/// Streams a serialized [`SnapshotManifest`] JSON payload and inserts every unique
/// entry `sha256` hash into `live_hashes` without allocating `Vec<SnapshotEntry>`
/// or `path` strings.
pub(crate) fn collect_snapshot_sha256s(
    bytes: &[u8],
    live_hashes: &mut BTreeSet<String>,
) -> Result<(), serde_json::Error> {
    let mut de = serde_json::Deserializer::from_slice(bytes);
    de.deserialize_map(ManifestHashesVisitor { live_hashes })?;
    de.end()?;
    Ok(())
}

#[derive(Default)]
struct EntryCounts {
    total_files: usize,
    markdown_count: usize,
    media_count: usize,
}

impl EntryCounts {
    fn record_kind(&mut self, kind: EntryKind) {
        self.total_files = self.total_files.saturating_add(1);
        match kind {
            EntryKind::Markdown => {
                self.markdown_count = self.markdown_count.saturating_add(1);
            }
            EntryKind::Image | EntryKind::Video | EntryKind::Audio | EntryKind::Pdf => {
                self.media_count = self.media_count.saturating_add(1);
            }
            EntryKind::Other => {}
        }
    }
}

struct EntryKindSeed<'a>(&'a mut EntryCounts);

impl<'de> DeserializeSeed<'de> for EntryKindSeed<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        let kind = deserializer.deserialize_map(EntryKindVisitor)?;
        self.0.record_kind(kind);
        Ok(())
    }
}

struct EntryKindVisitor;

impl<'de> Visitor<'de> for EntryKindVisitor {
    type Value = EntryKind;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a snapshot entry object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut kind: Option<EntryKind> = None;
        while let Some(key) = map.next_key::<&str>()? {
            if key == "kind" {
                kind = Some(map.next_value::<EntryKind>()?);
            } else {
                let _: IgnoredAny = map.next_value()?;
            }
        }
        kind.ok_or_else(|| de::Error::missing_field("kind"))
    }
}

struct EntriesCountSeed<'a>(&'a mut EntryCounts);

impl<'de> DeserializeSeed<'de> for EntriesCountSeed<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_seq(EntriesCountVisitor(self.0))
    }
}

struct EntriesCountVisitor<'a>(&'a mut EntryCounts);

impl<'de> Visitor<'de> for EntriesCountVisitor<'_> {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a sequence of snapshot entries")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        while seq.next_element_seed(EntryKindSeed(self.0))?.is_some() {}
        Ok(())
    }
}

struct SummaryVisitor;

impl<'de> Visitor<'de> for SummaryVisitor {
    type Value = SnapshotSummary;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a snapshot manifest JSON object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut id: Option<String> = None;
        let mut created_at_secs: Option<u64> = None;
        let mut created_at_ms: u64 = 0;
        let mut device: Option<String> = None;
        let mut note: Option<String> = None;
        let mut parent_id: Option<String> = None;
        let mut saw_entries = false;
        let mut counts = EntryCounts::default();
        let mut total_bytes: Option<u64> = None;
        let mut unique_blobs: Option<usize> = None;

        while let Some(key) = map.next_key::<&str>()? {
            match key {
                "id" => id = Some(map.next_value()?),
                "created_at_secs" => created_at_secs = Some(map.next_value()?),
                "created_at_ms" => created_at_ms = map.next_value()?,
                "device" => device = Some(map.next_value()?),
                "note" => note = Some(map.next_value()?),
                "parent_id" => parent_id = map.next_value()?,
                "entries" => {
                    saw_entries = true;
                    map.next_value_seed(EntriesCountSeed(&mut counts))?;
                }
                "total_bytes" => total_bytes = Some(map.next_value()?),
                "unique_blobs" => unique_blobs = Some(map.next_value()?),
                _ => {
                    let _: IgnoredAny = map.next_value()?;
                }
            }
        }

        if !saw_entries {
            return Err(de::Error::missing_field("entries"));
        }

        Ok(SnapshotSummary {
            id: id.ok_or_else(|| de::Error::missing_field("id"))?,
            created_at_secs: created_at_secs
                .ok_or_else(|| de::Error::missing_field("created_at_secs"))?,
            created_at_ms,
            device: device.ok_or_else(|| de::Error::missing_field("device"))?,
            note: note.ok_or_else(|| de::Error::missing_field("note"))?,
            parent_id,
            total_files: counts.total_files,
            markdown_count: counts.markdown_count,
            media_count: counts.media_count,
            total_bytes: total_bytes.ok_or_else(|| de::Error::missing_field("total_bytes"))?,
            unique_blobs: unique_blobs.ok_or_else(|| de::Error::missing_field("unique_blobs"))?,
        })
    }
}

struct ManifestHashesVisitor<'a> {
    live_hashes: &'a mut BTreeSet<String>,
}

impl<'de> Visitor<'de> for ManifestHashesVisitor<'_> {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a snapshot manifest JSON object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let mut saw_entries = false;
        while let Some(key) = map.next_key::<&str>()? {
            if key == "entries" {
                saw_entries = true;
                map.next_value_seed(EntriesHashesSeed(self.live_hashes))?;
            } else {
                let _: IgnoredAny = map.next_value()?;
            }
        }
        if !saw_entries {
            return Err(de::Error::missing_field("entries"));
        }
        Ok(())
    }
}

struct EntriesHashesSeed<'a>(&'a mut BTreeSet<String>);

impl<'de> DeserializeSeed<'de> for EntriesHashesSeed<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_seq(EntriesHashesVisitor(self.0))
    }
}

struct EntriesHashesVisitor<'a>(&'a mut BTreeSet<String>);

impl<'de> Visitor<'de> for EntriesHashesVisitor<'_> {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a sequence of snapshot entries")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        while seq.next_element_seed(EntryHashSeed(self.0))?.is_some() {}
        Ok(())
    }
}

struct EntryHashSeed<'a>(&'a mut BTreeSet<String>);

impl<'de> DeserializeSeed<'de> for EntryHashSeed<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_map(EntryHashVisitor(self.0))
    }
}

struct EntryHashVisitor<'a>(&'a mut BTreeSet<String>);

impl<'de> Visitor<'de> for EntryHashVisitor<'_> {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a snapshot entry object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let mut saw_sha256 = false;
        while let Some(key) = map.next_key::<&str>()? {
            if key == "sha256" {
                saw_sha256 = true;
                map.next_value_seed(InsertUniqueStrSeed(self.0))?;
            } else {
                let _: IgnoredAny = map.next_value()?;
            }
        }
        if !saw_sha256 {
            return Err(de::Error::missing_field("sha256"));
        }
        Ok(())
    }
}

struct InsertUniqueStrSeed<'a>(&'a mut BTreeSet<String>);

impl<'de> DeserializeSeed<'de> for InsertUniqueStrSeed<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_str(InsertUniqueStrVisitor(self.0))
    }
}

struct InsertUniqueStrVisitor<'a>(&'a mut BTreeSet<String>);

impl Visitor<'_> for InsertUniqueStrVisitor<'_> {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a SHA-256 hex string")
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<(), E> {
        if !self.0.contains(value) {
            self.0.insert(value.to_owned());
        }
        Ok(())
    }
}

/// Splits newest-first snapshot IDs into `(kept_ids, pruned_ids)`.
/// Keeps at least `keep` newest snapshots plus any ID pinned by active peer baselines.
#[must_use]
pub(crate) fn partition_kept_pruned(
    snapshot_ids: Vec<String>,
    keep: usize,
    pinned_ids: &BTreeSet<String>,
) -> (Vec<String>, Vec<String>) {
    let mut kept = Vec::new();
    let mut pruned = Vec::new();
    for (idx, id) in snapshot_ids.into_iter().enumerate() {
        if idx < keep || pinned_ids.contains(&id) {
            kept.push(id);
        } else {
            pruned.push(id);
        }
    }
    (kept, pruned)
}

pub(crate) fn get_decrypted_or_plain(
    backend: &dyn SyncBackend,
    crypto: Option<&EncryptionKey>,
    key: &str,
) -> SyncResult<Option<Vec<u8>>> {
    let Some(raw) = backend.get_object(key)? else {
        return Ok(None);
    };
    if let Some(c) = crypto {
        Ok(Some(c.open(key.as_bytes(), &raw)?))
    } else {
        Ok(Some(raw))
    }
}

pub(crate) fn list_snapshot_keys(backend: &dyn SyncBackend) -> SyncResult<Vec<String>> {
    Ok(backend
        .list_prefix(SNAPSHOTS_PREFIX)?
        .into_iter()
        .filter(|k| k.ends_with(".json"))
        .collect())
}

pub(crate) fn list_snapshot_summaries(
    backend: &dyn SyncBackend,
    crypto: Option<&EncryptionKey>,
) -> SyncResult<Vec<SnapshotSummary>> {
    let keys = list_snapshot_keys(backend)?;
    let mut out = Vec::with_capacity(keys.len());
    for key in keys {
        if let Some(bytes) = get_decrypted_or_plain(backend, crypto, &key)? {
            let summary = parse_snapshot_summary(&bytes)
                .map_err(|e| SyncError::Format(format!("parse {key}: {e}")))?;
            out.push(summary);
        }
    }
    out.sort_by(|a, b| {
        b.timestamp_ms()
            .cmp(&a.timestamp_ms())
            .then_with(|| b.id.cmp(&a.id))
    });
    Ok(out)
}

pub(crate) fn latest_snapshot(
    backend: &dyn SyncBackend,
    crypto: Option<&EncryptionKey>,
) -> SyncResult<Option<SnapshotManifest>> {
    let mut keys = list_snapshot_keys(backend)?;
    if keys.is_empty() {
        return Ok(None);
    }
    let newest_key = if keys.iter().all(|k| is_canonical_snapshot_key(k)) {
        keys.sort();
        keys.pop()
    } else {
        list_snapshot_summaries(backend, crypto)?
            .into_iter()
            .next()
            .map(|s| snapshot_object_key(&s.id))
    };
    let Some(key) = newest_key else {
        return Ok(None);
    };
    let Some(bytes) = get_decrypted_or_plain(backend, crypto, &key)? else {
        return Ok(None);
    };
    let manifest: SnapshotManifest = serde_json::from_slice(&bytes)
        .map_err(|e| SyncError::Format(format!("parse {key}: {e}")))?;
    Ok(Some(manifest))
}

pub(crate) fn list_snapshot_ids_newest_first(
    backend: &dyn SyncBackend,
    crypto: Option<&EncryptionKey>,
) -> SyncResult<Vec<String>> {
    let mut keys = list_snapshot_keys(backend)?;
    if keys.iter().all(|k| is_canonical_snapshot_key(k)) {
        keys.sort_by(|a, b| b.cmp(a));
        return Ok(keys
            .into_iter()
            .filter_map(|k| snapshot_id_from_key(&k).map(str::to_owned))
            .collect());
    }
    Ok(list_snapshot_summaries(backend, crypto)?
        .into_iter()
        .map(|s| s.id)
        .collect())
}

pub(crate) fn collect_live_hashes_for_ids(
    backend: &dyn SyncBackend,
    crypto: Option<&EncryptionKey>,
    kept_ids: &[String],
) -> SyncResult<BTreeSet<String>> {
    let mut live_hashes = BTreeSet::new();
    for id in kept_ids {
        let key = snapshot_object_key(id);
        if let Some(bytes) = get_decrypted_or_plain(backend, crypto, &key)? {
            collect_snapshot_sha256s(&bytes, &mut live_hashes)
                .map_err(|e| SyncError::Format(format!("parse {key}: {e}")))?;
        }
    }
    Ok(live_hashes)
}

#[cfg(test)]
#[path = "snapshot_io_tests.rs"]
mod tests;
