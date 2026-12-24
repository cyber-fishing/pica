//! Copy-on-Write (CoW) branch types, bounded base-snapshot history, and
//! UTF-8 text-edit helpers shared by [`crate::cow::CowSessionStore`].

use std::collections::{BTreeMap, HashMap, VecDeque};

use pica_buffer::{BufferOffset, TextEdit};
use pica_workspace::{DocumentId, WorkspacePath};
use serde::{Deserialize, Serialize};
use similar::{Algorithm, DiffOp, capture_diff_slices};

use crate::error::{ErrorCode, ToolFailure};
use crate::merge::MergeConflict;
use crate::revision::RevisionToken;

/// Maximum historical base snapshots retained per document for automatic
/// concurrent multi-agent 3-way merge.
const MAX_BASE_SNAPSHOTS_PER_DOC: usize = 16;

/// Stable identifier for one Agent Copy-on-Write branch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct CowBranchId(u64);

impl CowBranchId {
    /// Creates a branch identifier from a raw integer.
    #[must_use]
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    /// Underlying numeric identifier.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// One document's Copy-on-Write replica inside an Agent's [`CowBranch`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CowDocumentReplica {
    /// Workspace-relative document path.
    pub path: WorkspacePath,
    /// Canonical document revision token when this replica forked.
    pub base_revision: RevisionToken,
    /// Immutable text snapshot at fork time.
    pub base_text: String,
    /// Current mutated text inside this Agent's isolated CoW branch.
    pub working_text: String,
    /// Number of staged edit calls applied to this replica.
    pub edit_count: usize,
}

/// One Agent's isolated Copy-on-Write workspace overlay.
#[derive(Clone, Debug)]
pub struct CowBranch {
    /// Stable branch ID.
    pub id: CowBranchId,
    /// Attributed Agent name (e.g. `"Claude Code"`, `"Codex"`).
    pub client: String,
    /// Optional human/task label.
    pub label: Option<String>,
    /// Mutated document replicas keyed by workspace path.
    pub documents: BTreeMap<WorkspacePath, CowDocumentReplica>,
    /// Files staged for creation upon merge.
    pub created_files: BTreeMap<WorkspacePath, String>,
    /// Pending renames (`from -> to`) staged in this branch.
    pub renames: Vec<(WorkspacePath, WorkspacePath)>,
}

/// Compact summary of one active [`CowBranch`] for `cow_status` & UI chrome.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CowBranchSummary {
    /// Branch ID.
    pub branch_id: u64,
    /// Attributed Agent name.
    pub client: String,
    /// Optional task label.
    pub label: Option<String>,
    /// Touched existing Markdown paths.
    pub paths: Vec<String>,
    /// Newly created file paths staged in this branch.
    pub created_paths: Vec<String>,
    /// Staged `(from, to)` renames.
    pub renames: Vec<(String, String)>,
    /// Total staged edit operations across documents.
    pub edit_count: usize,
}

/// One pending multi-agent merge conflict waiting for unified inline resolution
/// in the live editor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingMergeConflict {
    /// Open document ID inside `WorkspaceSession`.
    pub document: DocumentId,
    /// Workspace-relative document path.
    pub path: WorkspacePath,
    /// Structured conflict payload (`base_text`, `ours_text`, competing `variants`).
    pub conflict: MergeConflict,
}

/// Per-file outcome returned by [`crate::cow::CowSessionStore::merge_branches`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CowMergedFileReport {
    /// Workspace-relative file path.
    pub path: String,
    /// New canonical document revision token after merge (if mutated).
    pub revision: Option<u64>,
    /// Number of cleanly auto-merged hunks.
    pub merged_hunks: usize,
    /// Structured conflicts requiring inline selection.
    pub conflicts: Vec<MergeConflict>,
    /// Branches that contributed to this file.
    pub branches: Vec<u64>,
    /// Whether this file merged with zero conflicts.
    pub clean: bool,
}

/// Full report returned by [`crate::cow::CowSessionStore::merge_branches`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CowMergeReport {
    /// Branches consumed by this merge.
    pub merged_branches: Vec<u64>,
    /// Per-file merge outcomes.
    pub files: Vec<CowMergedFileReport>,
    /// Newly created files applied during merge.
    pub created_files: Vec<String>,
    /// Renamed `(from, to)` files applied during merge.
    pub renamed_files: Vec<(String, String)>,
    /// Total number of conflicts across all merged files.
    pub total_conflicts: usize,
    /// `true` when every file merged cleanly without conflict.
    pub clean: bool,
}

/// Bounded per-document history of recent pre-Agent canonical snapshots used
/// for automatic concurrent multi-agent 3-way merge.
#[derive(Debug, Default)]
pub struct CowBaseHistory {
    snapshots: HashMap<WorkspacePath, VecDeque<(RevisionToken, String, Option<String>)>>,
}

impl CowBaseHistory {
    /// Records a pre-Agent canonical document snapshot for `(path, revision)`.
    pub fn record(&mut self, path: &WorkspacePath, revision: RevisionToken, text: String) {
        self.record_by(path, revision, text, None);
    }

    /// Records a pre-Agent snapshot attributed to `writer_client` so `AutoApply`
    /// can auto-merge concurrent edits from distinct Agents while preserving
    /// single-client optimistic concurrency checks.
    pub fn record_by(
        &mut self,
        path: &WorkspacePath,
        revision: RevisionToken,
        text: String,
        writer_client: Option<String>,
    ) {
        let queue = self.snapshots.entry(path.clone()).or_default();
        if queue.iter().any(|(rev, _, _)| *rev == revision) {
            return;
        }
        queue.push_back((revision, text, writer_client));
        while queue.len() > MAX_BASE_SNAPSHOTS_PER_DOC {
            queue.pop_front();
        }
    }

    /// Looks up a previously recorded pre-Agent canonical text for `(path, revision)`.
    #[must_use]
    pub fn get(&self, path: &WorkspacePath, revision: RevisionToken) -> Option<&str> {
        self.snapshots
            .get(path)?
            .iter()
            .find(|(rev, _, _)| *rev == revision)
            .map(|(_, text, _)| text.as_str())
    }

    /// Looks up a snapshot for `caller_client`; when `allow_same_client` is `false`,
    /// ignores snapshots written by the exact same client (preserving optimistic
    /// concurrency for single-client retries in `AutoApply`).
    #[must_use]
    pub fn get_for_client(
        &self,
        path: &WorkspacePath,
        revision: RevisionToken,
        caller_client: Option<&str>,
        allow_same_client: bool,
    ) -> Option<&str> {
        self.snapshots
            .get(path)?
            .iter()
            .find_map(|(rev, text, writer)| {
                if *rev != revision {
                    return None;
                }
                if !allow_same_client
                    && let (Some(w), Some(c)) = (writer.as_deref(), caller_client)
                    && w == c
                {
                    return None;
                }
                Some(text.as_str())
            })
    }
}

/// Applies non-overlapping UTF-8 byte `TextEdit`s onto an in-memory string copy.
pub(crate) fn apply_text_edits_to_string(
    base: &str,
    edits: &[TextEdit],
) -> Result<String, ToolFailure> {
    let mut sorted: Vec<&TextEdit> = edits.iter().collect();
    sorted.sort_by_key(|e| (e.range.start.get(), e.range.end.get()));
    let mut out = String::with_capacity(base.len());
    let mut cursor = 0usize;
    for edit in sorted {
        let start = edit.range.start.get();
        let end = edit.range.end.get();
        if start > end
            || end > base.len()
            || start < cursor
            || !base.is_char_boundary(start)
            || !base.is_char_boundary(end)
        {
            return Err(ToolFailure::new(
                ErrorCode::InvalidEdit,
                format!(
                    "CoW edit range {start}..{end} is invalid for document length {}",
                    base.len()
                ),
            ));
        }
        out.push_str(&base[cursor..start]);
        out.push_str(&edit.replacement);
        cursor = end;
    }
    out.push_str(&base[cursor..]);
    Ok(out)
}

/// Computes minimal non-overlapping `TextEdit`s turning `before` into `after`.
pub(crate) fn diff_text_edits(before: &str, after: &str) -> Vec<TextEdit> {
    if before == after {
        return Vec::new();
    }
    let old_lines = split_lines_offsets(before);
    let new_lines = split_lines_offsets(after);
    let old_s: Vec<&str> = old_lines.iter().map(|(_, s)| *s).collect();
    let new_s: Vec<&str> = new_lines.iter().map(|(_, s)| *s).collect();
    let mut edits = Vec::new();
    for op in capture_diff_slices(Algorithm::Myers, &old_s, &new_s) {
        match op {
            DiffOp::Equal { .. } => {}
            DiffOp::Delete {
                old_index, old_len, ..
            } => {
                let start = old_lines
                    .get(old_index)
                    .map_or(before.len(), |(off, _)| *off);
                let end = old_lines
                    .get(old_index + old_len)
                    .map_or(before.len(), |(off, _)| *off);
                edits.push(TextEdit::replace(
                    BufferOffset::new(start)..BufferOffset::new(end),
                    "",
                ));
            }
            DiffOp::Insert {
                old_index,
                new_index,
                new_len,
            } => {
                let at = old_lines
                    .get(old_index)
                    .map_or(before.len(), |(off, _)| *off);
                let text: String = new_s[new_index..new_index + new_len]
                    .iter()
                    .copied()
                    .collect();
                edits.push(TextEdit::insert(BufferOffset::new(at), text));
            }
            DiffOp::Replace {
                old_index,
                old_len,
                new_index,
                new_len,
            } => {
                let start = old_lines
                    .get(old_index)
                    .map_or(before.len(), |(off, _)| *off);
                let end = old_lines
                    .get(old_index + old_len)
                    .map_or(before.len(), |(off, _)| *off);
                let text: String = new_s[new_index..new_index + new_len]
                    .iter()
                    .copied()
                    .collect();
                edits.push(TextEdit::replace(
                    BufferOffset::new(start)..BufferOffset::new(end),
                    text,
                ));
            }
        }
    }
    edits
}

fn split_lines_offsets(text: &str) -> Vec<(usize, &str)> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut start = 0usize;
    for (idx, ch) in text.char_indices() {
        if ch == '\n' {
            let end = idx + 1;
            out.push((start, &text[start..end]));
            start = end;
        }
    }
    if start < text.len() {
        out.push((start, &text[start..]));
    }
    out
}
