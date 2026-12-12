//! A normal save reads the compact index and writes one new body. Persisted
//! bodies belong on disk until the user explicitly opens a timeline.

use std::io::{self, Read as _};
use std::sync::{Arc, Mutex, mpsc};

use super::*;
use crate::ui_kit::try_write_atomic;

struct Entry {
    meta: HistoryEntryMeta,
    // In-memory stores, legacy imports, and writes awaiting a successful commit.
    body: Option<String>,
}

impl From<HistorySnapshot> for Entry {
    fn from(snap: HistorySnapshot) -> Self {
        Self {
            meta: HistoryEntryMeta::from_snapshot(&snap),
            body: Some(snap.content),
        }
    }
}

impl Entry {
    fn read(&self, dir: Option<&Path>) -> Option<String> {
        if let Some(body) = &self.body {
            return Some(body.clone());
        }
        let len = self.meta.byte_len;
        if len > MAX_SNAPSHOT_BYTES {
            return None;
        }
        let path = dir?.join(format!("{}.txt", self.meta.id));
        let file = open_regular(&path, len).ok()?;
        let mut content = String::with_capacity(len);
        file.take(len as u64 + 1)
            .read_to_string(&mut content)
            .ok()?;
        (content.len() == len && fnv1a_u64(content.as_bytes()) == self.meta.content_hash)
            .then_some(content)
    }

    fn matches(&self, dir: Option<&Path>, content: &str) -> bool {
        self.meta.byte_len == content.len()
            && self.meta.content_hash == fnv1a_u64(content.as_bytes())
            && self.read(dir).as_deref() == Some(content)
    }
}

// Multiple windows can have independent workers for the same note.
// Serialize their read/allocate/write cycle, without holding any UI lock.
static HISTORY_LOCKS: [Mutex<()>; 64] = [const { Mutex::new(()) }; 64];
const MAX_INDEX_BYTES: usize = 64 * 1024;

fn open_regular(path: &Path, limit: usize) -> io::Result<std::fs::File> {
    let meta = path.symlink_metadata()?;
    if !meta.is_file() || meta.len() > limit as u64 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    std::fs::File::open(path)
}

#[derive(Default)]
struct Timeline {
    entries: Vec<Entry>,
    evicted: Vec<u64>,
    base_index: Option<u64>,
}

impl Timeline {
    fn trim(&mut self) {
        if self.entries.len() > MAX_SNAPSHOTS_PER_DOC {
            self.evicted.extend(
                self.entries
                    .drain(MAX_SNAPSHOTS_PER_DOC..)
                    .map(|e| e.meta.id),
            );
        }
    }
    fn from_snapshots(snapshots: Vec<HistorySnapshot>) -> Self {
        Self {
            entries: snapshots.into_iter().map(Entry::from).collect(),
            evicted: Vec::new(),
            base_index: None,
        }
    }
}

pub(super) struct HistoryWorkerState {
    cache_dir: Option<PathBuf>,
    legacy_dir: Option<PathBuf>,
    next_id: u64,
    // No entry here after a disk commit, including for closed tabs.
    pending: BTreeMap<String, Timeline>,
    waker: Arc<Mutex<Option<rune::Waker>>>,
    update_tx: mpsc::Sender<HistoryUpdate>,
    #[cfg(test)]
    stats: Arc<HistoryWorkerStats>,
}

impl HistoryWorkerState {
    pub(super) fn new(store: &LocalHistoryStore, update_tx: mpsc::Sender<HistoryUpdate>) -> Self {
        let mut pending = BTreeMap::new();
        if !store.is_disk_backed() {
            for (path, snaps) in &store.by_path {
                pending.insert(
                    path.clone(),
                    Timeline::from_snapshots(snaps.iter().map(|s| (**s).clone()).collect()),
                );
            }
        }
        Self {
            cache_dir: store.cache_dir.clone(),
            legacy_dir: store.legacy_dir.clone(),
            next_id: store.next_id,
            pending,
            waker: Arc::clone(&store.waker),
            update_tx,
            #[cfg(test)]
            stats: Arc::clone(&store.stats),
        }
    }

    pub(super) fn run(mut self, cmd_rx: mpsc::Receiver<HistoryCommand>) {
        for cmd in cmd_rx {
            let (path, record, select, preview) = match cmd {
                HistoryCommand::EnsureBaseline {
                    rel_path,
                    rope,
                    created_at_secs,
                } => (
                    rel_path,
                    Some((rope, HistoryReason::Opened, created_at_secs)),
                    false,
                    None,
                ),
                HistoryCommand::Record {
                    rel_path,
                    rope,
                    reason,
                    created_at_secs,
                    select_on_ui,
                    preview,
                } => (
                    rel_path,
                    Some((rope, reason, created_at_secs)),
                    select_on_ui,
                    preview,
                ),
                HistoryCommand::Load { rel_path, preview } => {
                    if preview.cancelled() {
                        continue;
                    }
                    (rel_path, None, false, Some(preview))
                }
                #[cfg(test)]
                HistoryCommand::Flush(done) => {
                    let _ = done.send(());
                    continue;
                }
            };
            let key = fnv1a_u64(path.as_bytes());
            let hash = format!("{key:016x}");
            let _guard =
                crate::async_slot::lock_mutex(&HISTORY_LOCKS[key as usize % HISTORY_LOCKS.len()]);
            if preview.as_ref().is_some_and(Preview::cancelled) && record.is_none() {
                continue;
            }
            let dir = self.cache_dir.as_ref().map(|root| root.join(&hash));
            let pending = self.pending.remove(&path);
            let retry = pending.is_some();
            let mut timeline = match pending {
                Some(entries) => entries,
                None => match self.load(&hash, dir.as_deref()) {
                    Ok(timeline) => timeline,
                    Err(_) => {
                        self.warn(&path, HistoryIssue::InvalidIndex, preview);
                        continue;
                    }
                },
            };
            if retry && let Some(root) = dir.as_deref() {
                // Another window may have committed while this one could not
                // write. Rebase only the still in-memory versions. Never replay
                // an out-of-date eviction list over a fresh index.
                match self.load(&hash, Some(root)) {
                    Ok(fresh) if fresh.base_index != timeline.base_index => {
                        if !self.merge_pending(&mut timeline, fresh, root) {
                            self.pending.insert(path.clone(), timeline);
                            self.warn(&path, HistoryIssue::WriteFailed, preview);
                            continue;
                        }
                    }
                    Err(_) => {
                        self.pending.insert(path.clone(), timeline);
                        self.warn(&path, HistoryIssue::InvalidIndex, preview);
                        continue;
                    }
                    _ => {}
                }
            }
            let mut recorded = None;
            if let Some((rope, reason, created_at_secs)) = record
                && rope.len() <= MAX_SNAPSHOT_BYTES
                && (reason != HistoryReason::Opened || timeline.entries.is_empty())
            {
                let content = rope.to_string();
                if reason == HistoryReason::Manual
                    || !timeline
                        .entries
                        .first()
                        .is_some_and(|s| s.matches(dir.as_deref(), &content))
                {
                    // Interrupted commits may leave unindexed bodies. Never overwrite one.
                    let Some(id) = self.reserve_id(dir.as_deref()) else {
                        self.warn(&path, HistoryIssue::WriteFailed, preview);
                        if retry {
                            self.pending.insert(path, timeline);
                        }
                        continue;
                    };
                    timeline.entries.insert(
                        0,
                        HistorySnapshot {
                            id,
                            created_at_secs,
                            reason,
                            char_count: content.chars().count(),
                            content,
                        }
                        .into(),
                    );
                    recorded = Some(id);
                    timeline.trim();
                }
            }
            // A failed body or index write must never discard the only copy.
            // Retry even on a duplicate save before dropping pending data.
            let keep = (recorded.is_some() || retry)
                && dir
                    .as_deref()
                    .is_none_or(|d| self.persist(d, &timeline).is_err());
            if keep && dir.is_some() && recorded.is_some() {
                self.warn(&path, HistoryIssue::WriteFailed, None);
            }
            if preview.as_ref().is_some_and(|p| !p.cancelled()) || dir.is_none() {
                self.publish(
                    &path,
                    dir.as_deref(),
                    &timeline,
                    recorded.filter(|_| select),
                    preview,
                );
            }
            if keep {
                self.pending.insert(path, timeline);
            }
        }
    }

    fn merge_pending(&mut self, pending: &mut Timeline, mut fresh: Timeline, dir: &Path) -> bool {
        let mut revisions = Vec::new();
        for entry in pending.entries.iter().rev().filter(|e| e.body.is_some()) {
            if fresh.entries.iter().any(|e| e.meta == entry.meta) {
                continue;
            }
            let Some(id) = self.reserve_id(Some(dir)) else {
                return false;
            };
            revisions.push((entry.meta.id, id));
        }
        for mut entry in pending.entries.drain(..).rev() {
            if let Some((_, id)) = revisions.iter().find(|(prior, _)| *prior == entry.meta.id) {
                entry.meta.id = *id;
                fresh.entries.insert(0, entry);
            }
        }
        fresh
            .entries
            .sort_by_key(|e| std::cmp::Reverse(e.meta.created_at_secs));
        fresh.trim();
        *pending = fresh;
        true
    }

    fn reserve_id(&mut self, dir: Option<&Path>) -> Option<u64> {
        for _ in 0..=MAX_SNAPSHOTS_PER_DOC {
            let id = self.next_id;
            self.next_id = self.next_id.checked_add(1)?;
            if dir.is_none_or(|d| d.join(format!("{id}.txt")).symlink_metadata().is_err()) {
                return Some(id);
            }
        }
        None
    }

    fn load(&mut self, hash: &str, dir: Option<&Path>) -> io::Result<Timeline> {
        let Some(dir) = dir else {
            return Ok(Timeline::default());
        };
        let mut timeline = if let Some(bytes) = read_index(dir)? {
            let entries: Vec<HistoryEntryMeta> = serde_json::from_slice(&bytes)?;
            let mut ids = std::collections::BTreeSet::new();
            if entries.len() > MAX_SNAPSHOTS_PER_DOC
                || entries.iter().any(|m| {
                    m.byte_len > MAX_SNAPSHOT_BYTES
                        || m.char_count > m.byte_len
                        || m.id == u64::MAX
                        || !ids.insert(m.id)
                })
            {
                return Err(io::ErrorKind::InvalidData.into());
            }
            Timeline {
                entries: entries
                    .into_iter()
                    .map(|meta| Entry { meta, body: None })
                    .collect(),
                base_index: Some(fnv1a_u64(&bytes)),
                ..Timeline::default()
            }
        } else {
            Timeline::default()
        };
        // Legacy single-file histories are materialized on the next write.
        if timeline.base_index.is_none() {
            for root in [&self.cache_dir, &self.legacy_dir].into_iter().flatten() {
                let path = root.join(format!("{hash}.json"));
                let max = MAX_SNAPSHOTS_PER_DOC * MAX_SNAPSHOT_BYTES * 6 + MAX_INDEX_BYTES;
                match open_regular(&path, max) {
                    Ok(file) => {
                        let reader = io::BufReader::new(file.take(max as u64 + 1));
                        let snaps: Vec<HistorySnapshot> = serde_json::from_reader(reader)?;
                        if snaps.len() > MAX_SNAPSHOTS_PER_DOC
                            || snaps.iter().any(|s| s.content.len() > MAX_SNAPSHOT_BYTES)
                        {
                            return Err(io::ErrorKind::InvalidData.into());
                        }
                        timeline = Timeline::from_snapshots(snaps);
                        break;
                    }
                    Err(e) if absent(&e) => continue,
                    Err(e) => return Err(e),
                }
            }
        }
        if let Some(max_id) = timeline.entries.iter().map(|s| s.meta.id).max() {
            self.next_id = self.next_id.max(max_id.saturating_add(1));
        }
        Ok(timeline)
    }

    fn warn(&self, path: &str, issue: HistoryIssue, preview: Option<Preview>) {
        self.send(HistoryUpdate {
            preview,
            rel_path: path.to_owned(),
            issue: Some(issue),
            index: Vec::new(),
            snapshots: Vec::new(),
            select_id: None,
        });
    }

    fn publish(
        &self,
        path: &str,
        dir: Option<&Path>,
        timeline: &Timeline,
        select_id: Option<u64>,
        preview: Option<Preview>,
    ) {
        // Initially load the latest pair to compare against the editor. Later
        // loads keep the latest and the chosen revision even after another save.
        let index = timeline
            .entries
            .iter()
            .map(|entry| entry.meta.clone())
            .collect();
        let preferred = select_id.or_else(|| preview.as_ref().and_then(|p| p.preferred));
        let evicted = preferred.is_some_and(|id| !timeline.entries.iter().any(|e| e.meta.id == id));
        let select_id = if evicted {
            timeline.entries.first().map(|e| e.meta.id)
        } else {
            select_id
        };
        let snapshots = timeline
            .entries
            .iter()
            .enumerate()
            .filter(|(pos, e)| {
                dir.is_none() || *pos == 0 || preferred.map_or(*pos == 1, |id| e.meta.id == id)
            })
            .filter_map(|(_, e)| {
                Some(HistorySnapshot {
                    id: e.meta.id,
                    created_at_secs: e.meta.created_at_secs,
                    reason: e.meta.reason,
                    char_count: e.meta.char_count,
                    content: e.read(dir)?,
                })
            })
            .collect();
        if preview.as_ref().is_some_and(Preview::cancelled) {
            return;
        }
        self.send(HistoryUpdate {
            issue: None,
            preview,
            rel_path: path.to_owned(),
            index,
            snapshots,
            select_id,
        });
    }

    fn send(&self, update: HistoryUpdate) {
        let _ = self.update_tx.send(update);
        let waker = crate::async_slot::lock_mutex(&self.waker).clone();
        if let Some(wake) = waker {
            wake();
        }
    }

    fn persist(&self, dir: &Path, timeline: &Timeline) -> std::io::Result<()> {
        #[cfg(test)]
        {
            let delay = self
                .stats
                .write_delay_ms
                .load(std::sync::atomic::Ordering::Relaxed);
            std::thread::sleep(std::time::Duration::from_millis(delay));
        }
        // A failed write may be retried after another window saved. A stale
        // timeline must never replace the newer index or its bodies.
        if read_index(dir)?.as_deref().map(fnv1a_u64) != timeline.base_index {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        for entry in &timeline.entries {
            if let Some(body) = &entry.body {
                try_write_atomic(&dir.join(format!("{}.txt", entry.meta.id)), body.as_bytes())?;
                #[cfg(test)]
                self.stats
                    .snapshot_files_written
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        }
        let index: Vec<_> = timeline.entries.iter().map(|e| &e.meta).collect();
        try_write_atomic(&dir.join("index.json"), &serde_json::to_vec(&index)?)?;
        #[cfg(test)]
        self.stats
            .index_files_written
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        for id in &timeline.evicted {
            let _ = std::fs::remove_file(dir.join(format!("{id}.txt")));
        }
        Ok(())
    }
}

fn absent(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

fn read_index(dir: &Path) -> io::Result<Option<Vec<u8>>> {
    let path = dir.join("index.json");
    let file = match open_regular(&path, MAX_INDEX_BYTES) {
        Ok(file) => file,
        Err(e) if absent(&e) => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut bytes = Vec::new();
    file.take(MAX_INDEX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_INDEX_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Some(bytes))
}
