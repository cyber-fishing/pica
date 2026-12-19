//! Bounded, stale-while-revalidate Markdown H1 / frontmatter title cache for `FilesPanel` (#540, #539).
//!
//! Keeps previously known note titles visible across incremental saves and watcher
//! refreshes so double-line sidebar rows never collapse to single-line height and
//! bounce back while re-reading from disk. Open documents extract their title directly
//! from their in-memory `Rope` with zero disk I/O and zero async frame gap.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};

use pica_buffer::{Bias, BufferOffset, TextSource as _};
use pica_workspace::{EntryKind, FileChanges, TreeEntry, WorkspacePath, WorkspaceSession};

/// Maximum number of cached note titles kept in memory (#539).
const MAX_CACHED_NOTE_TITLES: usize = 2048;

type NoteTitleBatch = Vec<(String, Option<String>)>;

pub(super) struct NoteTitleCache {
    titles: HashMap<String, Option<String>>,
    stale: HashSet<String>,
    pending: HashSet<String>,
    tx: Sender<NoteTitleBatch>,
    rx: Receiver<NoteTitleBatch>,
}

impl NoteTitleCache {
    #[must_use]
    pub(super) fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            titles: HashMap::new(),
            stale: HashSet::new(),
            pending: HashSet::new(),
            tx,
            rx,
        }
    }

    /// Returns the last known extracted title for `rel`, if any.
    #[must_use]
    pub(super) fn get(&self, rel: &str) -> Option<&str> {
        self.titles.get(rel).and_then(|v| v.as_deref())
    }

    /// Removes cached/stale/pending state for a deleted or renamed path.
    pub(super) fn remove(&mut self, rel: &str) {
        self.titles.remove(rel);
        self.stale.remove(rel);
        self.pending.remove(rel);
    }

    /// Marks every cached entry stale without erasing currently displayed titles,
    /// preventing double-line sidebar rows from collapsing on `Rescan` or full refresh.
    pub(super) fn mark_all_stale(&mut self) {
        self.stale.extend(self.titles.keys().cloned());
    }

    /// Marks paths affected by `changes` stale while preserving their previous titles
    /// until fresh values arrive (stale-while-revalidate, #540).
    pub(super) fn mark_changes_stale(&mut self, changes: &FileChanges) {
        match changes {
            FileChanges::None => {}
            FileChanges::Rescan => self.mark_all_stale(),
            FileChanges::Paths(paths) => {
                for path in paths {
                    let key = path.as_str();
                    if self.titles.contains_key(key) {
                        self.stale.insert(key.to_owned());
                    }
                }
            }
        }
    }

    /// Refreshes titles for visible Markdown entries in `entries`:
    /// - Open documents read directly from their in-memory `Rope` (zero disk I/O, zero flicker).
    /// - Closed missing/stale entries probe off-thread in live UI windows without clearing
    ///   existing titles, or synchronously in headless/test mode.
    pub(super) fn refresh_visible(
        &mut self,
        entries: &[TreeEntry],
        session: &WorkspaceSession,
        waker: Option<&rune::Waker>,
    ) {
        // Bound cache size before adding new entries (#539).
        if self.titles.len() > MAX_CACHED_NOTE_TITLES {
            let visible: HashSet<&str> = entries
                .iter()
                .filter(|e| e.kind == EntryKind::Markdown)
                .map(|e| e.path.as_str())
                .collect();
            self.titles.retain(|k, _| visible.contains(k.as_str()));
            self.stale.retain(|k| self.titles.contains_key(k));
        }

        let mut to_probe: Vec<(String, PathBuf)> = Vec::new();
        for entry in entries {
            if entry.kind != EntryKind::Markdown {
                continue;
            }
            let key = entry.path.as_str();
            let needs_refresh = !self.titles.contains_key(key) || self.stale.contains(key);
            if !needs_refresh {
                continue;
            }
            if let Some(title) = extract_open_doc_title(session, &entry.path) {
                self.titles.insert(key.to_owned(), title);
                self.stale.remove(key);
                self.pending.remove(key);
                continue;
            }
            if to_probe.len() < 120 && !self.pending.contains(key) {
                to_probe.push((key.to_owned(), session.absolute(&entry.path)));
            }
        }

        if to_probe.is_empty() {
            return;
        }

        if let Some(waker) = waker.filter(|_| !(cfg!(test) || rune::is_headless())) {
            let keys: Vec<String> = to_probe.iter().map(|(k, _)| k.clone()).collect();
            for key in &keys {
                self.pending.insert(key.clone());
                self.stale.remove(key);
            }
            let tx = self.tx.clone();
            let waker = waker.clone();
            if rune::task::spawn("pica-files-note-titles", move || {
                let results: NoteTitleBatch = to_probe
                    .into_iter()
                    .map(|(k, abs)| (k, read_markdown_head_title(&abs)))
                    .collect();
                let _ = tx.send(results);
                waker();
            })
            .is_err()
            {
                for key in keys {
                    self.pending.remove(&key);
                    self.stale.insert(key);
                }
            }
        } else {
            for (key, abs) in to_probe {
                let title = read_markdown_head_title(&abs);
                self.stale.remove(&key);
                self.pending.remove(&key);
                self.titles.insert(key, title);
            }
        }
    }

    /// Drains all completed off-thread title probe batches, returning `true` only
    /// when at least one cached title actually changed.
    pub(super) fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok(batch) = self.rx.try_recv() {
            for (rel, title) in batch {
                self.pending.remove(&rel);
                if self.titles.get(&rel) != Some(&title) {
                    self.titles.insert(rel, title);
                    changed = true;
                }
            }
        }
        changed
    }

    /// Whether every queued off-thread title probe has completed and drained.
    #[cfg(test)]
    #[must_use]
    pub(super) fn is_settled(&self) -> bool {
        self.pending.is_empty()
    }
}

/// Extracts the H1/frontmatter title directly from an open document's live `Rope`,
/// returning `None` if `path` is not currently open in `session`.
fn extract_open_doc_title(
    session: &WorkspaceSession,
    path: &WorkspacePath,
) -> Option<Option<String>> {
    let doc_id = session.find_open(path)?;
    let doc = session.document(doc_id)?;
    let text = doc.text();
    let end = text.clip_offset(BufferOffset::new(2048), Bias::Left);
    let head = text.slice(BufferOffset::ZERO..end);
    Some(pica_workspace::extract_markdown_title(&head))
}

pub(super) fn read_markdown_head_title(path: &Path) -> Option<String> {
    use std::io::Read as _;
    let mut file = std::fs::File::open(path).ok()?;
    let mut buf = [0u8; 2048];
    let n = file.read(&mut buf).ok()?;
    let head = String::from_utf8_lossy(&buf[..n]);
    pica_workspace::extract_markdown_title(&head)
}
