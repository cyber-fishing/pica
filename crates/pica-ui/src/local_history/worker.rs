//! A normal save reads the compact index and writes one new body. Persisted
//! bodies belong on disk until the user explicitly opens a timeline.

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
        self.body
            .clone()
            .or_else(|| std::fs::read_to_string(dir?.join(format!("{}.txt", self.meta.id))).ok())
    }

    fn matches(&self, dir: Option<&Path>, content: &str) -> bool {
        self.meta.byte_len == content.len()
            && self.meta.content_hash == fnv1a_u64(content.as_bytes())
            && self.read(dir).as_deref() == Some(content)
    }
}

#[derive(Default)]
struct Timeline {
    entries: Vec<Entry>,
    evicted: Vec<u64>,
}

impl Timeline {
    fn from_snapshots(snapshots: Vec<HistorySnapshot>) -> Self {
        Self {
            entries: snapshots.into_iter().map(Entry::from).collect(),
            evicted: Vec::new(),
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
                pending.insert(path.clone(), Timeline::from_snapshots(snaps.clone()));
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
            let hash = fnv1a_hex(path.as_bytes());
            let dir = self.cache_dir.as_ref().map(|root| root.join(&hash));
            let pending = self.pending.remove(&path);
            let retry = pending.is_some();
            let mut timeline = pending.unwrap_or_else(|| self.load(&hash, dir.as_deref()));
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
                    let id = self.next_id;
                    self.next_id = self.next_id.saturating_add(1);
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
                    if timeline.entries.len() > MAX_SNAPSHOTS_PER_DOC {
                        timeline.evicted.extend(
                            timeline
                                .entries
                                .drain(MAX_SNAPSHOTS_PER_DOC..)
                                .map(|e| e.meta.id),
                        );
                    }
                }
            }
            // A failed body or index write must never discard the only copy.
            // Retry even on a duplicate save before dropping pending data.
            let keep = (recorded.is_some() || retry)
                && dir
                    .as_deref()
                    .is_none_or(|d| self.persist(d, &timeline).is_err());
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

    fn load(&mut self, hash: &str, dir: Option<&Path>) -> Timeline {
        let timeline = if let Some(dir) = dir
            && let Ok(bytes) = std::fs::read(dir.join("index.json"))
            && let Ok(entries) = serde_json::from_slice::<Vec<HistoryEntryMeta>>(&bytes)
        {
            Timeline {
                entries: entries
                    .into_iter()
                    .map(|meta| Entry { meta, body: None })
                    .collect(),
                evicted: Vec::new(),
            }
        } else {
            // Legacy single-file histories are materialized on the next write.
            [&self.cache_dir, &self.legacy_dir]
                .into_iter()
                .flatten()
                .find_map(|root| {
                    let bytes = std::fs::read(root.join(format!("{hash}.json"))).ok()?;
                    serde_json::from_slice(&bytes)
                        .ok()
                        .map(Timeline::from_snapshots)
                })
                .unwrap_or_default()
        };
        if let Some(max_id) = timeline.entries.iter().map(|s| s.meta.id).max() {
            self.next_id = self.next_id.max(max_id.saturating_add(1));
        }
        timeline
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
        let _ = self.update_tx.send(HistoryUpdate {
            preview,
            rel_path: path.to_owned(),
            index,
            snapshots,
            select_id,
        });
        if let Ok(slot) = self.waker.lock()
            && let Some(waker) = slot.as_ref()
        {
            waker();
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
