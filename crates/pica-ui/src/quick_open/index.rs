//! One palette session owns a bounded header cache. Previews are fetched
//! only for displayed rows. A cache miss never excludes a file from search.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use pica_buffer::Rope;
use pica_workspace::{
    FileLister, FileStamp, MarkdownSummary, RankedPath, ScanCancel, WorkspaceCatalog,
    WorkspacePath, WorkspaceSession, extract_markdown_summary, rank_paths_cancellable,
};

use super::{QuickOpenRow, ROW_LIMIT, make_row};

const CACHE_BUDGET: usize = 8 * 1024 * 1024;
const HEADING_LIMIT: usize = 12;
const FULLTEXT_SCAN_LIMIT: usize = 400;
const FULLTEXT_HIT_LIMIT: usize = 20;
const FULLTEXT_MAX_BYTES: u64 = 256 * 1024;

#[derive(Default)]
struct Entries {
    notes: HashMap<usize, Arc<MarkdownSummary>>,
    bytes: usize,
}

pub(super) struct NoteIndex {
    root: PathBuf,
    lister: FileLister,
    catalog: WorkspaceCatalog,
    open: HashMap<WorkspacePath, Rope>,
    cache: Mutex<Entries>,
}

impl NoteIndex {
    pub(super) fn new(workspace: &WorkspaceSession) -> Self {
        let open = workspace
            .open_documents()
            .filter_map(|(id, path)| {
                let doc = workspace.document(id)?;
                Some((path.clone(), doc.text().clone()))
            })
            .collect();
        Self {
            root: workspace.root().to_path_buf(),
            lister: workspace.file_lister(),
            catalog: WorkspaceCatalog::open(workspace.root()),
            open,
            cache: Mutex::default(),
        }
    }

    fn find_body_snippet(
        &self,
        path: &WorkspacePath,
        needle_lower: &str,
    ) -> Option<(usize, String)> {
        if !path.is_markdown() || needle_lower.chars().count() < 2 {
            return None;
        }
        let content = if let Some(rope) = self.open.get(path) {
            rope.to_string()
        } else {
            let abs = self.root.join(path.as_str());
            let meta = std::fs::metadata(&abs).ok()?;
            if meta.len() > FULLTEXT_MAX_BYTES {
                return None;
            }
            std::fs::read_to_string(&abs).ok()?
        };
        for (idx, line) in content.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if trimmed.to_lowercase().contains(needle_lower) {
                let snippet: String = trimmed.chars().take(120).collect();
                return Some((idx + 1, snippet));
            }
        }
        None
    }

    fn read(&self, path: &WorkspacePath, preview: bool) -> Option<MarkdownSummary> {
        if !path.is_markdown() {
            return None;
        }
        if !preview
            && !self.open.contains_key(path)
            && let Ok(meta) = std::fs::metadata(self.root.join(path.as_str()))
            && let Some(stamp) = FileStamp::from_metadata(&meta)
            && let Some(summary) =
                self.catalog
                    .get_markdown_summary(path.as_str(), stamp, HEADING_LIMIT)
        {
            return Some(summary);
        }
        let prefix = if let Some(text) = self.open.get(path) {
            pica_workspace::markdown_preview_prefix(text)
        } else {
            self.lister.markdown_prefix(path).ok()?
        };
        Some(extract_markdown_summary(
            &prefix,
            HEADING_LIMIT,
            if preview { 8 } else { 0 },
        ))
    }

    fn headings(&self, idx: usize, path: &WorkspacePath) -> Option<Arc<MarkdownSummary>> {
        if !path.is_markdown() {
            return None;
        }
        if let Some(hit) = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .notes
            .get(&idx)
        {
            return Some(Arc::clone(hit));
        }
        let summary = Arc::new(self.read(path, false)?);
        let size = std::mem::size_of::<MarkdownSummary>()
            + 64
            + summary.title.as_ref().map_or(0, String::capacity)
            + summary.headings.capacity() * std::mem::size_of::<String>()
            + summary.headings.iter().map(String::capacity).sum::<usize>();
        let mut cache = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if size <= CACHE_BUDGET.saturating_sub(cache.bytes) && !cache.notes.contains_key(&idx) {
            cache.bytes += size;
            cache.notes.insert(idx, Arc::clone(&summary));
        }
        Some(summary)
    }
}

#[derive(Default)]
pub(super) struct Matches {
    pub(super) rows: Vec<QuickOpenRow>,
    pub(super) meta: HashMap<String, MarkdownSummary>,
}

pub(super) struct Query<'a> {
    pub files: &'a [WorkspacePath],
    pub starred: &'a [String],
    pub recents: &'a [String],
    pub index: Option<&'a NoteIndex>,
    pub query: &'a str,
    pub cancel: &'a ScanCancel,
}

type HeaderHits = [Vec<(usize, Option<String>)>; 4];

impl Query<'_> {
    pub(super) fn run(&self, mut publish_exact: impl FnMut(Matches)) -> Matches {
        let text = self.query.trim();
        if text.is_empty() {
            return self.defaults();
        }
        let paths = rank_paths_cancellable(text, self.files, ROW_LIMIT, self.cancel);
        if self.cancel.is_cancelled() {
            return Matches::default();
        }
        let mut groups: [Vec<usize>; 7] = std::array::from_fn(|_| Vec::new());
        for hit in &paths {
            let file = &self.files[hit.index];
            let name = file.file_name();
            let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
            let priority = if file.as_str().eq_ignore_ascii_case(text)
                || name.eq_ignore_ascii_case(text)
                || stem.eq_ignore_ascii_case(text)
            {
                0
            } else if name
                .get(..text.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(text))
            {
                3
            } else {
                6
            };
            groups[priority].push(hit.index);
        }
        let Some(index) = self.index else {
            return self.render(&groups, &paths, &HashMap::new());
        };
        // An explicit filename always wins. Make Enter available independently
        // of the rest of the corpus, while looking for additional matches.
        if !groups[0].is_empty() && self.files.len() > ROW_LIMIT {
            publish_exact(self.render(&groups[..1], &paths, &HashMap::new()));
        }
        let needle = text.to_lowercase();
        let mut headings = HashMap::new();
        for hits in self.header_hits(index, &needle) {
            for (group, results) in [1, 2, 4, 5].into_iter().zip(hits) {
                for (idx, heading) in results.into_iter().take(ROW_LIMIT - groups[group].len()) {
                    if let Some(heading) = heading {
                        headings.insert(idx, heading);
                    }
                    groups[group].push(idx);
                }
            }
        }
        // A stronger filename match opens the file at its remembered position.
        // Only a result found by its section should navigate within the note.
        for idx in &groups[0] {
            headings.remove(idx);
        }
        for idx in &groups[3] {
            if !groups[2].contains(idx) {
                headings.remove(idx);
            }
        }
        let mut matches = self.render(&groups, &paths, &headings);
        // #598 M1.3: Unified Quick Open surfaces full-text body matches right
        // alongside file & heading hits (never hidden behind 0-match fallback).
        if !self.cancel.is_cancelled() && needle.chars().count() >= 2 {
            let matched_paths: HashSet<String> =
                matches.rows.iter().map(|r| r.path.clone()).collect();
            let mut fulltext_added = 0usize;
            for path in self
                .files
                .iter()
                .filter(|path| path.is_markdown())
                .take(FULLTEXT_SCAN_LIMIT)
            {
                if self.cancel.is_cancelled() || fulltext_added >= FULLTEXT_HIT_LIMIT {
                    break;
                }
                if matched_paths.contains(path.as_str()) {
                    continue;
                }
                if let Some((line, snippet)) = index.find_body_snippet(path, &needle) {
                    let title = index.read(path, true).and_then(|summary| {
                        let t = summary.title.clone();
                        matches
                            .meta
                            .entry(path.as_str().to_owned())
                            .or_insert(summary);
                        t
                    });
                    let mut row = make_row(
                        path,
                        title,
                        None,
                        Vec::new(),
                        self.starred.iter().any(|s| s == path.as_str()),
                        self.recents.iter().any(|s| s == path.as_str()),
                    );
                    row.matched_snippet = Some((line, snippet));
                    matches.rows.push(row);
                    fulltext_added += 1;
                }
            }
        }
        matches
    }

    fn header_hits(&self, index: &NoteIndex, needle: &str) -> Vec<HeaderHits> {
        let cached = index
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .notes
            .len();
        let cold = self.files.len().saturating_sub(cached);
        let workers = if cold < 1024 {
            1
        } else {
            std::thread::available_parallelism().map_or(1, |n| n.get().min(4))
        };
        if workers < 2 {
            return vec![self.scan_headers(index, needle, 0, self.files)];
        }
        // Join contiguous ranges in path order, irrespective of disk latency.
        // The ranking worker itself processes the final range.
        let size = self.files.len().div_ceil(workers);
        std::thread::scope(|scope| {
            let mut tasks = Vec::with_capacity(workers);
            for (n, chunk) in self.files.chunks(size).enumerate() {
                let scan = move || self.scan_headers(index, needle, n * size, chunk);
                let job = if n + 1 < workers {
                    std::thread::Builder::new().spawn_scoped(scope, scan).ok()
                } else {
                    None
                };
                tasks.push((job, scan));
            }
            let mut results = tasks
                .into_iter()
                .rev()
                .map(|(job, scan)| match job {
                    Some(job) => job
                        .join()
                        .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
                    None => scan(),
                })
                .collect::<Vec<_>>();
            results.reverse();
            results
        })
    }

    fn scan_headers(
        &self,
        index: &NoteIndex,
        needle: &str,
        start: usize,
        files: &[WorkspacePath],
    ) -> HeaderHits {
        let mut hits: HeaderHits = Default::default();
        for (i, path) in files.iter().enumerate() {
            if self.cancel.is_cancelled() {
                break;
            }
            let idx = start + i;
            let Some(note) = index.headings(idx, path) else {
                continue;
            };
            let title = note.title.as_deref().unwrap_or_default().to_lowercase();
            let mut partial = None;
            let exact = note.headings.iter().find(|heading| {
                let lower = heading.to_lowercase();
                if partial.is_none() && lower.contains(needle) {
                    partial = Some(heading.as_str());
                }
                lower == needle
            });
            let (group, heading) = if title == needle {
                (0, None)
            } else if let Some(h) = exact {
                (1, Some(h.as_str()))
            } else if title.contains(needle) {
                (2, None)
            } else if let Some(h) = partial {
                (3, Some(h))
            } else {
                continue;
            };
            if hits[group].len() < ROW_LIMIT {
                hits[group].push((idx, heading.map(str::to_owned)));
            }
        }
        hits
    }

    fn defaults(&self) -> Matches {
        let mut order = Vec::with_capacity(ROW_LIMIT);
        let mut seen = HashSet::new();
        for rel in self.starred.iter().chain(self.recents) {
            if self.cancel.is_cancelled() {
                return Matches::default();
            }
            if let Ok(idx) = self.files.binary_search_by(|p| p.as_str().cmp(rel))
                && seen.insert(idx)
            {
                order.push(idx);
            }
            if order.len() == ROW_LIMIT {
                break;
            }
        }
        for idx in 0..self.files.len() {
            if order.len() == ROW_LIMIT {
                break;
            }
            if seen.insert(idx) {
                order.push(idx);
            }
        }
        self.render(&[order], &[], &HashMap::new())
    }

    fn render(
        &self,
        groups: &[Vec<usize>],
        paths: &[RankedPath],
        headings: &HashMap<usize, String>,
    ) -> Matches {
        let mut matches = Matches::default();
        let mut seen = HashSet::new();
        for &idx in groups.iter().flatten() {
            if matches.rows.len() == ROW_LIMIT || self.cancel.is_cancelled() {
                break;
            }
            if !seen.insert(idx) {
                continue;
            }
            let path = &self.files[idx];
            let title = self
                .index
                .and_then(|index| index.read(path, true))
                .and_then(|summary| {
                    let title = summary.title.clone();
                    matches.meta.insert(path.as_str().to_owned(), summary);
                    title
                });
            let positions = paths
                .iter()
                .find(|hit| hit.index == idx)
                .map(|hit| hit.matched.positions.clone())
                .unwrap_or_default();
            matches.rows.push(make_row(
                path,
                title,
                headings.get(&idx).cloned(),
                positions,
                self.starred.iter().any(|s| s == path.as_str()),
                self.recents.iter().any(|s| s == path.as_str()),
            ));
        }
        matches
    }
}
