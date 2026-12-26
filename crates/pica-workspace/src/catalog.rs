//! Two-tier (process-wide LRU + persistent `.pica-cache/catalog-v1.json`)
//! `(mtime, byte_len, dialect)` incremental Markdown catalog shared across
//! `WorkspaceIndex`, `QuickOpen`, and workspace text statistics scanning.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, Metadata};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, RwLock};
use std::time::UNIX_EPOCH;

use pica_buffer::BufferOffset;
use pica_markdown::{DialectFlags, OutlineItem};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::atomic::write_atomic;
use crate::inbox::MarkdownSummary;
use crate::text_stats::TextStats;

/// File name inside [`crate::WORKSPACE_CACHE_DIR`] (`.pica-cache`).
pub const CATALOG_FILE_NAME: &str = "catalog-v1.json";

const CATALOG_SCHEMA_VERSION: u32 = 1;
const MAX_CATALOG_ENTRIES: usize = 50_000;
const MAX_CATALOG_FILE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_CACHED_ROOTS: usize = 16;

/// Lightweight on-disk change stamp derived from file length and mtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileStamp {
    /// File length in bytes.
    pub len: u64,
    /// Seconds relative to Unix epoch (negative for pre-1970 timestamps).
    pub mtime_secs: i64,
    /// Sub-second nanoseconds (`0..1_000_000_000`).
    pub mtime_nanos: u32,
}

impl FileStamp {
    /// Extracts a [`FileStamp`] from filesystem metadata, or `None` if mtime is unavailable.
    #[must_use]
    pub fn from_metadata(meta: &Metadata) -> Option<Self> {
        let modified = meta.modified().ok()?;
        let (mtime_secs, mtime_nanos) = match modified.duration_since(UNIX_EPOCH) {
            Ok(dur) => (i64::try_from(dur.as_secs()).ok()?, dur.subsec_nanos()),
            Err(err) => {
                let dur = err.duration();
                let secs = i64::try_from(dur.as_secs()).ok()?;
                (-secs, dur.subsec_nanos())
            }
        };
        Some(Self {
            len: meta.len(),
            mtime_secs,
            mtime_nanos,
        })
    }
}

/// Packs all [`DialectFlags`] booleans into a deterministic bitmask.
///
/// Destructuring every field ensures adding a new dialect flag becomes a
/// compile error until its cache-key bit is assigned.
#[must_use]
pub(crate) const fn dialect_bits(dialect: DialectFlags) -> u32 {
    let DialectFlags {
        tables,
        strikethrough,
        task_lists,
        gfm_autolinks,
        frontmatter,
        math,
        mermaid,
        footnotes,
        callouts,
        superscript_subscript,
        highlight,
        glossary,
        safe_inline_html,
        cjk_friendly_emphasis,
        empty_nested_list_items,
    } = dialect;
    (tables as u32)
        | ((strikethrough as u32) << 1)
        | ((task_lists as u32) << 2)
        | ((gfm_autolinks as u32) << 3)
        | ((frontmatter as u32) << 4)
        | ((math as u32) << 5)
        | ((mermaid as u32) << 6)
        | ((footnotes as u32) << 7)
        | ((callouts as u32) << 8)
        | ((superscript_subscript as u32) << 9)
        | ((highlight as u32) << 10)
        | ((glossary as u32) << 11)
        | ((safe_inline_html as u32) << 12)
        | ((cjk_friendly_emphasis as u32) << 13)
        | ((empty_nested_list_items as u32) << 14)
}

/// Serializable outline entry stored in the persistent workspace catalog.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CachedOutlineItem {
    pub(crate) level: u8,
    pub(crate) range: [usize; 2],
    pub(crate) title_range: [usize; 2],
    pub(crate) title: String,
    pub(crate) slug: String,
}

impl From<&OutlineItem> for CachedOutlineItem {
    fn from(item: &OutlineItem) -> Self {
        Self {
            level: item.level,
            range: [item.range.start.get(), item.range.end.get()],
            title_range: [item.title_range.start.get(), item.title_range.end.get()],
            title: item.title.clone(),
            slug: item.slug.clone(),
        }
    }
}

impl CachedOutlineItem {
    pub(crate) fn into_outline_item(self) -> OutlineItem {
        OutlineItem {
            level: self.level,
            range: BufferOffset::new(self.range[0])..BufferOffset::new(self.range[1]),
            title_range: BufferOffset::new(self.title_range[0])
                ..BufferOffset::new(self.title_range[1]),
            title: self.title,
            slug: self.slug,
        }
    }
}

/// Serializable unresolved local link extracted from a document's CST.
///
/// Link existence (`LinkStatus`) is intentionally omitted and always probed
/// against the live filesystem on index build so target deletions or creations
/// take effect immediately even when citing Markdown files are unchanged.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CachedLink {
    pub(crate) destination: String,
    pub(crate) raw: String,
    pub(crate) suffix: String,
    pub(crate) raw_suffix: String,
    pub(crate) span: [usize; 2],
    pub(crate) edit_span: [usize; 2],
    pub(crate) target: Option<String>,
    pub(crate) target_invalid: bool,
}

/// Serializable CST-derived index facts for one closed Markdown file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct CachedIndexPayload {
    pub(crate) dialect_bits: u32,
    pub(crate) outline: Vec<CachedOutlineItem>,
    pub(crate) frontmatter: Option<Map<String, Value>>,
    pub(crate) links: Vec<CachedLink>,
}

/// One persisted entry inside `catalog-v1.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct CatalogEntry {
    pub(crate) stamp: FileStamp,
    pub(crate) stats: TextStats,
    pub(crate) index: Option<CachedIndexPayload>,
}

#[derive(Deserialize)]
struct CatalogDiskFormat {
    version: u32,
    entries: BTreeMap<String, CatalogEntry>,
}

#[derive(Serialize)]
struct CatalogDiskRef<'a> {
    version: u32,
    entries: &'a BTreeMap<String, CatalogEntry>,
}

#[derive(Default)]
struct CatalogData {
    entries: BTreeMap<String, CatalogEntry>,
}

struct RootSlot {
    last_touch: u64,
    data: Arc<RwLock<CatalogData>>,
}

#[derive(Default)]
struct CatalogStore {
    tick: u64,
    roots: HashMap<PathBuf, RootSlot>,
}

fn store() -> &'static Mutex<CatalogStore> {
    static STORE: OnceLock<Mutex<CatalogStore>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(CatalogStore::default()))
}

fn catalog_path(root: &Path) -> PathBuf {
    root.join(crate::WORKSPACE_CACHE_DIR)
        .join(CATALOG_FILE_NAME)
}

fn canonical_root(root: &Path) -> PathBuf {
    fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf())
}

fn load_from_disk(root: &Path) -> CatalogData {
    let path = catalog_path(root);
    let Ok(meta) = fs::metadata(&path) else {
        return CatalogData::default();
    };
    if !meta.is_file() || meta.len() > MAX_CATALOG_FILE_BYTES {
        return CatalogData::default();
    }
    let Ok(bytes) = fs::read(&path) else {
        return CatalogData::default();
    };
    let Ok(parsed) = serde_json::from_slice::<CatalogDiskFormat>(&bytes) else {
        return CatalogData::default();
    };
    if parsed.version != CATALOG_SCHEMA_VERSION || parsed.entries.len() > MAX_CATALOG_ENTRIES {
        return CatalogData::default();
    }
    CatalogData {
        entries: parsed.entries,
    }
}

fn persist_to_disk(root: &Path, bytes: &[u8]) {
    let cache_dir = root.join(crate::WORKSPACE_CACHE_DIR);
    if fs::create_dir_all(&cache_dir).is_err() {
        return;
    }
    let gitignore = cache_dir.join(".gitignore");
    if !gitignore.exists() {
        let _ = write_atomic(&gitignore, b"*\n");
    }
    let _ = write_atomic(&catalog_path(root), bytes);
}

fn serialize_entries(entries: &BTreeMap<String, CatalogEntry>) -> Option<Vec<u8>> {
    let payload = CatalogDiskRef {
        version: CATALOG_SCHEMA_VERSION,
        entries,
    };
    serde_json::to_vec(&payload).ok()
}

/// Cheap handle to a workspace's incremental Markdown catalog.
#[derive(Clone)]
pub struct WorkspaceCatalog {
    root: PathBuf,
    data: Arc<RwLock<CatalogData>>,
}

impl WorkspaceCatalog {
    /// Opens (or attaches to) the catalog for `root`, lazily loading
    /// `<root>/.pica-cache/catalog-v1.json` once per process.
    #[must_use]
    pub fn open(root: &Path) -> Self {
        let key = canonical_root(root);
        let mut guard = store().lock().unwrap_or_else(PoisonError::into_inner);
        guard.tick = guard.tick.saturating_add(1);
        let tick = guard.tick;
        if let Some(slot) = guard.roots.get_mut(&key) {
            slot.last_touch = tick;
            return Self {
                root: key,
                data: Arc::clone(&slot.data),
            };
        }
        // Release the global store mutex while reading the JSON file from disk.
        drop(guard);
        let loaded = Arc::new(RwLock::new(load_from_disk(&key)));
        let mut guard = store().lock().unwrap_or_else(PoisonError::into_inner);
        guard.tick = guard.tick.saturating_add(1);
        let tick = guard.tick;
        if let Some(slot) = guard.roots.get_mut(&key) {
            slot.last_touch = tick;
            return Self {
                root: key,
                data: Arc::clone(&slot.data),
            };
        }
        if guard.roots.len() >= MAX_CACHED_ROOTS
            && let Some(oldest) = guard
                .roots
                .iter()
                .min_by_key(|(_, slot)| slot.last_touch)
                .map(|(k, _)| k.clone())
        {
            guard.roots.remove(&oldest);
        }
        guard.roots.insert(
            key.clone(),
            RootSlot {
                last_touch: tick,
                data: Arc::clone(&loaded),
            },
        );
        Self {
            root: key,
            data: loaded,
        }
    }

    /// Returns cached CST index facts when `stamp` and `dialect` both match.
    pub(crate) fn get_index(
        &self,
        rel_path: &str,
        stamp: FileStamp,
        dialect: DialectFlags,
    ) -> Option<CachedIndexPayload> {
        let bits = dialect_bits(dialect);
        let data = self.data.read().unwrap_or_else(PoisonError::into_inner);
        let entry = data.entries.get(rel_path)?;
        if entry.stamp != stamp {
            return None;
        }
        let payload = entry.index.as_ref()?;
        (payload.dialect_bits == bits).then(|| payload.clone())
    }

    /// Returns cached editorial text statistics when `stamp` matches.
    #[must_use]
    pub fn get_text_stats(&self, rel_path: &str, stamp: FileStamp) -> Option<TextStats> {
        let data = self.data.read().unwrap_or_else(PoisonError::into_inner);
        let entry = data.entries.get(rel_path)?;
        (entry.stamp == stamp).then_some(entry.stats)
    }

    /// Derives a title + headings [`MarkdownSummary`] (without body preview)
    /// directly from cached index metadata when `stamp` matches.
    #[must_use]
    pub fn get_markdown_summary(
        &self,
        rel_path: &str,
        stamp: FileStamp,
        max_headings: usize,
    ) -> Option<MarkdownSummary> {
        let data = self.data.read().unwrap_or_else(PoisonError::into_inner);
        let entry = data.entries.get(rel_path)?;
        if entry.stamp != stamp {
            return None;
        }
        let payload = entry.index.as_ref()?;
        let mut title = payload
            .frontmatter
            .as_ref()
            .and_then(|map| map.get("title"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let mut headings = Vec::new();
        for item in &payload.outline {
            if item.title.is_empty() {
                continue;
            }
            if item.level == 1 && title.is_none() {
                title = Some(item.title.clone());
            } else if (1..=4).contains(&item.level)
                && headings.len() < max_headings
                && title.as_deref() != Some(item.title.as_str())
            {
                headings.push(item.title.clone());
            }
            if title.is_some() && headings.len() >= max_headings {
                break;
            }
        }
        Some(MarkdownSummary {
            title,
            headings,
            preview: String::new(),
        })
    }

    /// Merges full catalog entries (stats + CST index), optionally pruning paths
    /// absent from `retain_paths`, and atomically persists when changed.
    pub(crate) fn upsert_entries(
        &self,
        updates: Vec<(String, CatalogEntry)>,
        retain_paths: Option<&HashSet<String>>,
    ) {
        let bytes = {
            let mut data = self.data.write().unwrap_or_else(PoisonError::into_inner);
            let mut dirty = false;
            if let Some(keep) = retain_paths {
                let before = data.entries.len();
                data.entries.retain(|path, _| keep.contains(path));
                if data.entries.len() != before {
                    dirty = true;
                }
            }
            for (rel_path, entry) in updates {
                if data.entries.get(&rel_path) != Some(&entry) {
                    data.entries.insert(rel_path, entry);
                    dirty = true;
                }
            }
            while data.entries.len() > MAX_CATALOG_ENTRIES {
                data.entries.pop_last();
                dirty = true;
            }
            if !dirty {
                return;
            }
            serialize_entries(&data.entries)
        };
        if let Some(bytes) = bytes {
            persist_to_disk(&self.root, &bytes);
        }
    }

    /// Merges text-statistics updates while preserving matching cached CST index
    /// payloads, persisting atomically only when at least one entry changed.
    pub fn upsert_text_stats(&self, updates: Vec<(String, FileStamp, TextStats)>) {
        if updates.is_empty() {
            return;
        }
        let bytes = {
            let mut data = self.data.write().unwrap_or_else(PoisonError::into_inner);
            let mut dirty = false;
            for (rel_path, stamp, stats) in updates {
                match data.entries.get_mut(&rel_path) {
                    Some(existing) if existing.stamp == stamp => {
                        if existing.stats != stats {
                            existing.stats = stats;
                            dirty = true;
                        }
                    }
                    Some(existing) => {
                        *existing = CatalogEntry {
                            stamp,
                            stats,
                            index: None,
                        };
                        dirty = true;
                    }
                    None => {
                        data.entries.insert(
                            rel_path,
                            CatalogEntry {
                                stamp,
                                stats,
                                index: None,
                            },
                        );
                        dirty = true;
                    }
                }
            }
            while data.entries.len() > MAX_CATALOG_ENTRIES {
                data.entries.pop_last();
                dirty = true;
            }
            if !dirty {
                return;
            }
            serialize_entries(&data.entries)
        };
        if let Some(bytes) = bytes {
            persist_to_disk(&self.root, &bytes);
        }
    }

    /// Evicts `root` from the process-wide in-memory cache so tests can verify
    /// cold reloads strictly from `.pica-cache/catalog-v1.json`.
    #[cfg(test)]
    pub(crate) fn clear_memory_cache_for_tests(root: &Path) {
        let key = canonical_root(root);
        let mut guard = store().lock().unwrap_or_else(PoisonError::into_inner);
        guard.roots.remove(&key);
    }
}

#[cfg(test)]
#[path = "catalog_tests.rs"]
mod tests;
