//! Range-only metadata about Agent transactions that actually committed.
//!
//! This is a foreground handoff, not a persistent presence protocol. Replacement
//! text stays in the transaction/undo history and is never copied into activity.

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use pica_buffer::{BufferOffset, Revision, TextEdit, TransactionOrigin};
use pica_editor::DocumentChange;
use pica_workspace::{DocumentId, WorkspacePath};
use serde_json::{Value, json};

/// Default recency window (5 minutes) for multi-agent collision detection.
pub const DEFAULT_COLLISION_WINDOW_MS: u64 = 5 * 60 * 1000;

/// Maximum touch records retained per workspace tracker.
const MAX_TRACKED_TOUCHES: usize = 512;

/// Maximum active workspaces retained in the process-wide session registry.
const MAX_TRACKED_WORKSPACES: usize = 64;

/// The before and after coordinates (and exact mutated slice text) of one edit
/// in a committed Agent transaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentEditRange {
    /// The replaced range in the transaction's pre-edit coordinates.
    pub before: Range<BufferOffset>,
    /// The inserted range after every edit in the same transaction was applied.
    /// This is empty for a deletion and marks the deletion's position.
    pub after: Range<BufferOffset>,
    /// Exact pre-edit UTF-8 text replaced by this edit (empty for pure insertions).
    pub before_text: String,
    /// Exact post-edit UTF-8 text inserted by this edit (empty for pure deletions).
    pub after_text: String,
}

/// One open-document transaction committed by an Agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentChange {
    /// The shared open document that changed.
    pub document: DocumentId,
    /// Its workspace path after the operation (relevant to renames).
    pub path: WorkspacePath,
    /// The document revision immediately after this transaction.
    pub revision: Revision,
    /// The actual transaction origin, including the client display name.
    pub origin: TransactionOrigin,
    /// Exact range & diff slice metadata for every non-noop edit, in transaction order.
    pub edits: Vec<AgentEditRange>,
    /// Whether the committed revision was saved to disk immediately.
    pub saved: bool,
    /// Whether this edit was applied in-memory-only awaiting inline Keep/Revert confirmation.
    pub in_memory_only: bool,
    /// Whether the target buffer already had unsaved user edits before this Agent transaction.
    pub was_dirty_before: bool,
    /// A visible post-commit save failure. The transaction remains in memory.
    pub save_error: Option<String>,
}

impl AgentChange {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn committed(
        document: DocumentId,
        path: WorkspacePath,
        change: &DocumentChange,
        edits: &[TextEdit],
        before_slices: Vec<String>,
        in_memory_only: bool,
        was_dirty_before: bool,
        save_error: Option<String>,
    ) -> Self {
        Self::committed_with_saved(
            document,
            path,
            change,
            edits,
            before_slices,
            in_memory_only,
            !in_memory_only && save_error.is_none(),
            was_dirty_before,
            save_error,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn committed_with_saved(
        document: DocumentId,
        path: WorkspacePath,
        change: &DocumentChange,
        edits: &[TextEdit],
        before_slices: Vec<String>,
        in_memory_only: bool,
        saved: bool,
        was_dirty_before: bool,
        save_error: Option<String>,
    ) -> Self {
        Self {
            document,
            path,
            revision: change.revision,
            origin: change.origin.clone(),
            edits: edit_ranges(edits, before_slices),
            saved,
            in_memory_only,
            was_dirty_before,
            save_error,
        }
    }

    pub(crate) fn renamed(
        document: DocumentId,
        path: WorkspacePath,
        revision: Revision,
        origin: TransactionOrigin,
        edits: &[TextEdit],
        before_slices: Vec<String>,
        save_error: Option<String>,
    ) -> Self {
        Self {
            document,
            path,
            revision,
            origin,
            edits: edit_ranges(edits, before_slices),
            saved: save_error.is_none(),
            in_memory_only: false,
            was_dirty_before: false,
            save_error,
        }
    }

    /// The originating client name, or `None` for a non-Agent origin.
    #[must_use]
    pub fn client(&self) -> Option<&str> {
        match &self.origin {
            TransactionOrigin::Agent { client } => Some(client),
            TransactionOrigin::User | TransactionOrigin::Plugin { .. } => None,
        }
    }
}

/// Converts sorted pre-edit coordinates to exact post-transaction coordinates,
/// attaching each non-noop edit's pre-edit and inserted slice for inline review.
pub(crate) fn edit_ranges(edits: &[TextEdit], before_slices: Vec<String>) -> Vec<AgentEditRange> {
    let mut removed = 0usize;
    let mut inserted = 0usize;
    let mut slices = before_slices.into_iter();
    edits
        .iter()
        .filter_map(|edit| {
            let before_text = slices.next().unwrap_or_default();
            if edit.is_noop() {
                return None;
            }
            let after_start = edit.range.start.saturating_sub(removed) + inserted;
            let after = after_start..after_start + edit.inserted_len();
            removed = removed.saturating_add(edit.removed_len());
            inserted = inserted.saturating_add(edit.inserted_len());
            Some(AgentEditRange {
                before: edit.range.clone(),
                after,
                before_text,
                after_text: edit.replacement.clone(),
            })
        })
        .collect()
}

pub(crate) fn save_error(error: Option<&crate::ToolFailure>) -> Option<String> {
    error.map(|error| format!("{}: {}", error.code.as_str(), error.message))
}

/// One recent touch of a document, section, or block by an agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentTouch {
    /// Workspace-relative document path.
    pub doc_path: String,
    /// Optional section slug or self-verifying block reference (`#path~4char`).
    pub target: Option<String>,
    /// Attributed agent name (e.g. `"Claude Code"`, `"Codex"`).
    pub agent_name: String,
    /// Epoch timestamp in milliseconds when the touch happened.
    pub timestamp_ms: u64,
    /// Command that touched this location.
    pub command: String,
    /// Whether the operation mutated (or proposed a mutation to) the document.
    pub is_write: bool,
}

/// Structured multi-agent collision alert attached to tool responses when
/// another agent recently touched the same document, section, or block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConcurrentAgentWarning {
    /// The other agent's display name.
    pub agent: String,
    /// Workspace-relative document path touched by the other agent.
    pub doc_path: String,
    /// Section slug or block ref touched by the other agent, if any.
    pub target: Option<String>,
    /// Overlap granularity: `"block"`, `"section"`, or `"document"`.
    pub overlap: &'static str,
    /// Timestamp (ms since epoch) of the other agent's most recent touch.
    pub last_touched_ms: u64,
    /// Command executed by the other agent.
    pub command: String,
    /// Whether the other agent's touch was a write.
    pub is_write: bool,
}

impl ConcurrentAgentWarning {
    /// Serializes this warning for inclusion in `concurrent_agents`.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut obj = json!({
            "agent": self.agent,
            "doc_path": self.doc_path,
            "overlap": self.overlap,
            "last_touched_ms": self.last_touched_ms,
            "command": self.command,
            "is_write": self.is_write,
        });
        if let (Some(target), Some(map)) = (&self.target, obj.as_object_mut()) {
            map.insert("target".to_owned(), Value::String(target.clone()));
        }
        obj
    }
}

/// Tracks recently touched `(doc_path, block_ref/section, agent_name, timestamp)`
/// records and detects overlapping multi-agent activity.
#[derive(Clone, Debug)]
pub struct AgentActivityTracker {
    window_ms: u64,
    touches: Vec<AgentTouch>,
}

impl Default for AgentActivityTracker {
    fn default() -> Self {
        Self::new(DEFAULT_COLLISION_WINDOW_MS)
    }
}

impl AgentActivityTracker {
    /// Creates a tracker that flags overlaps within `window_ms` milliseconds.
    #[must_use]
    pub const fn new(window_ms: u64) -> Self {
        Self {
            window_ms,
            touches: Vec::new(),
        }
    }

    /// Checks for concurrent touches by other agents on the same document or
    /// target without recording `touch` (used by `dry_run` previews).
    #[must_use]
    pub fn check(&mut self, touch: &AgentTouch) -> Vec<ConcurrentAgentWarning> {
        self.prune_expired(touch.timestamp_ms);
        self.collect_warnings(touch)
    }

    /// Records `touch` and returns any overlapping recent activity from other
    /// agents within the configured window.
    pub fn record_and_check(&mut self, touch: AgentTouch) -> Vec<ConcurrentAgentWarning> {
        self.prune_expired(touch.timestamp_ms);
        let warnings = self.collect_warnings(&touch);
        self.record_only(touch);
        warnings
    }

    /// Records `touch` without computing warnings.
    pub fn record_only(&mut self, touch: AgentTouch) {
        self.prune_expired(touch.timestamp_ms);
        if let Some(existing) = self.touches.iter_mut().find(|entry| {
            entry.agent_name == touch.agent_name
                && entry.doc_path == touch.doc_path
                && entry.target == touch.target
        }) {
            existing.timestamp_ms = existing.timestamp_ms.max(touch.timestamp_ms);
            existing.command = touch.command;
            existing.is_write = existing.is_write || touch.is_write;
        } else {
            self.touches.push(touch);
            if self.touches.len() > MAX_TRACKED_TOUCHES {
                let overflow = self.touches.len() - MAX_TRACKED_TOUCHES;
                self.touches.drain(..overflow);
            }
        }
    }

    /// Currently retained recent touches.
    #[must_use]
    pub fn recent_touches(&self) -> &[AgentTouch] {
        &self.touches
    }

    fn prune_expired(&mut self, now_ms: u64) {
        self.touches
            .retain(|entry| now_ms.saturating_sub(entry.timestamp_ms) < self.window_ms);
    }

    fn collect_warnings(&self, current: &AgentTouch) -> Vec<ConcurrentAgentWarning> {
        // Keep the single highest-priority overlap per `(other_agent, doc_path)` so
        // an agent that read then edited a section does not emit duplicate warnings.
        let mut by_agent: HashMap<String, ConcurrentAgentWarning> = HashMap::new();
        for existing in &self.touches {
            if existing.doc_path != current.doc_path || existing.agent_name == current.agent_name {
                continue;
            }
            let overlap = classify_overlap(current.target.as_deref(), existing.target.as_deref());
            let warning = ConcurrentAgentWarning {
                agent: existing.agent_name.clone(),
                doc_path: existing.doc_path.clone(),
                target: existing.target.clone(),
                overlap,
                last_touched_ms: existing.timestamp_ms,
                command: existing.command.clone(),
                is_write: existing.is_write,
            };
            match by_agent.get_mut(&existing.agent_name) {
                Some(prev) => {
                    let better_rank = overlap_rank(warning.overlap) < overlap_rank(prev.overlap);
                    let same_rank = overlap_rank(warning.overlap) == overlap_rank(prev.overlap);
                    let better_write = same_rank && warning.is_write && !prev.is_write;
                    let same_write = same_rank && warning.is_write == prev.is_write;
                    let newer = same_write && warning.last_touched_ms > prev.last_touched_ms;
                    if better_rank || better_write || newer {
                        *prev = warning;
                    }
                }
                None => {
                    by_agent.insert(existing.agent_name.clone(), warning);
                }
            }
        }
        let mut warnings: Vec<ConcurrentAgentWarning> = by_agent.into_values().collect();
        warnings.sort_by(|left, right| {
            overlap_rank(left.overlap)
                .cmp(&overlap_rank(right.overlap))
                .then_with(|| right.is_write.cmp(&left.is_write))
                .then_with(|| right.last_touched_ms.cmp(&left.last_touched_ms))
                .then_with(|| left.agent.cmp(&right.agent))
                .then_with(|| left.target.cmp(&right.target))
        });
        warnings
    }
}

fn classify_overlap(current: Option<&str>, other: Option<&str>) -> &'static str {
    if let (Some(a), Some(b)) = (current, other)
        && a == b
    {
        if a.starts_with('#') {
            return "block";
        }
        return "section";
    }
    "document"
}

const fn overlap_rank(overlap: &str) -> u8 {
    match overlap.as_bytes() {
        b"block" => 0,
        b"section" => 1,
        _ => 2,
    }
}

fn workspace_registry() -> &'static Mutex<HashMap<PathBuf, AgentActivityTracker>> {
    static REGISTRY: OnceLock<Mutex<HashMap<PathBuf, AgentActivityTracker>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn canonical_workspace_key(root: &Path) -> PathBuf {
    std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf())
}

/// Records `touch` in the active workspace session registry (or checks only
/// when `record` is `false`, e.g. for `dry_run`) and returns concurrent agent
/// warnings across active sessions sharing the same workspace root.
pub(crate) fn workspace_touch(
    workspace_root: &Path,
    window_ms: u64,
    touch: AgentTouch,
    record: bool,
) -> Vec<ConcurrentAgentWarning> {
    let key = canonical_workspace_key(workspace_root);
    let mut guard = match workspace_registry().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    if !guard.contains_key(&key) && guard.len() >= MAX_TRACKED_WORKSPACES {
        // Evict the oldest inactive workspace entry.
        if let Some(evict_key) = guard
            .iter()
            .min_by_key(|(_, tracker)| {
                tracker
                    .touches
                    .iter()
                    .map(|t| t.timestamp_ms)
                    .max()
                    .unwrap_or(0)
            })
            .map(|(k, _)| k.clone())
        {
            guard.remove(&evict_key);
        }
    }
    let tracker = guard
        .entry(key)
        .or_insert_with(|| AgentActivityTracker::new(window_ms));
    tracker.window_ms = window_ms;
    if record {
        tracker.record_and_check(touch)
    } else {
        tracker.check(&touch)
    }
}

/// Returns non-expired recent touches recorded for `workspace_root` at `now_ms`,
/// pruning any expired entries from the workspace tracker first (#535).
pub(crate) fn workspace_recent_touches_at(workspace_root: &Path, now_ms: u64) -> Vec<AgentTouch> {
    let key = canonical_workspace_key(workspace_root);
    let mut guard = match workspace_registry().lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    let Some(tracker) = guard.get_mut(&key) else {
        return Vec::new();
    };
    tracker.prune_expired(now_ms);
    let touches = tracker.touches.clone();
    if tracker.touches.is_empty() {
        guard.remove(&key);
    }
    touches
}

/// Returns recent touches recorded for `workspace_root` pruned against real current time.
pub(crate) fn workspace_recent_touches(workspace_root: &Path) -> Vec<AgentTouch> {
    workspace_recent_touches_at(workspace_root, crate::clock::now_millis())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_use_post_transaction_cjk_and_emoji_byte_coordinates() {
        let edits = vec![
            TextEdit::replace(BufferOffset::new(1)..BufferOffset::new(4), "你🙂"),
            TextEdit::insert(BufferOffset::new(8), "好"),
            TextEdit::delete(BufferOffset::new(12)..BufferOffset::new(15)),
        ];
        let ranges = edit_ranges(
            &edits,
            vec!["abc".to_owned(), String::new(), "xyz".to_owned()],
        );
        assert_eq!(ranges[0].before, BufferOffset::new(1)..BufferOffset::new(4));
        assert_eq!(ranges[0].after, BufferOffset::new(1)..BufferOffset::new(8));
        assert_eq!(ranges[0].before_text, "abc");
        assert_eq!(ranges[0].after_text, "你🙂");
        assert_eq!(
            ranges[1].after,
            BufferOffset::new(12)..BufferOffset::new(15)
        );
        assert_eq!(ranges[1].before_text, "");
        assert_eq!(ranges[1].after_text, "好");
        assert_eq!(
            ranges[2].after,
            BufferOffset::new(19)..BufferOffset::new(19)
        );
        assert_eq!(ranges[2].before_text, "xyz");
        assert_eq!(ranges[2].after_text, "");
    }

    #[test]
    fn noop_edits_do_not_create_phantom_activity_ranges() {
        let edits = vec![
            TextEdit::insert(BufferOffset::ZERO, ""),
            TextEdit::insert(BufferOffset::new(2), "x"),
        ];
        let ranges = edit_ranges(&edits, vec![String::new(), String::new()]);
        assert_eq!(ranges.len(), 1);
        assert_eq!(ranges[0].after, BufferOffset::new(2)..BufferOffset::new(3));
    }

    #[test]
    fn tracker_detects_block_section_and_document_collisions_and_expires() {
        let mut tracker = AgentActivityTracker::new(10_000);
        assert!(
            tracker
                .record_and_check(AgentTouch {
                    doc_path: "guide.md".to_owned(),
                    target: Some("#2~k7f2".to_owned()),
                    agent_name: "Claude Code".to_owned(),
                    timestamp_ms: 1_000,
                    command: "doc_apply_edits".to_owned(),
                    is_write: true,
                })
                .is_empty()
        );
        // Same agent touching again emits no collision warning.
        assert!(
            tracker
                .record_and_check(AgentTouch {
                    doc_path: "guide.md".to_owned(),
                    target: Some("#2~k7f2".to_owned()),
                    agent_name: "Claude Code".to_owned(),
                    timestamp_ms: 2_000,
                    command: "doc_apply_edits".to_owned(),
                    is_write: true,
                })
                .is_empty()
        );
        // Different agent on the same block gets a "block" overlap warning.
        let warnings = tracker.record_and_check(AgentTouch {
            doc_path: "guide.md".to_owned(),
            target: Some("#2~k7f2".to_owned()),
            agent_name: "Codex".to_owned(),
            timestamp_ms: 3_000,
            command: "doc_apply_edits".to_owned(),
            is_write: true,
        });
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].agent, "Claude Code");
        assert_eq!(warnings[0].overlap, "block");
        assert_eq!(warnings[0].target.as_deref(), Some("#2~k7f2"));

        // Different agent on another section in the same doc gets a "document" overlap warning.
        let doc_warnings = tracker.record_and_check(AgentTouch {
            doc_path: "guide.md".to_owned(),
            target: Some("setup".to_owned()),
            agent_name: "Cursor".to_owned(),
            timestamp_ms: 4_000,
            command: "doc_edit_section".to_owned(),
            is_write: true,
        });
        assert_eq!(doc_warnings.len(), 2);
        assert!(doc_warnings.iter().all(|w| w.overlap == "document"));

        // Another agent on the exact same section gets a "section" overlap warning ranked first.
        let sec_warnings = tracker.record_and_check(AgentTouch {
            doc_path: "guide.md".to_owned(),
            target: Some("setup".to_owned()),
            agent_name: "Gemini CLI".to_owned(),
            timestamp_ms: 5_000,
            command: "doc_edit_section".to_owned(),
            is_write: true,
        });
        assert_eq!(sec_warnings[0].agent, "Cursor");
        assert_eq!(sec_warnings[0].overlap, "section");

        // After the window expires, older touches no longer trigger warnings.
        let expired = tracker.record_and_check(AgentTouch {
            doc_path: "guide.md".to_owned(),
            target: Some("#2~k7f2".to_owned()),
            agent_name: "OpenCode".to_owned(),
            timestamp_ms: 50_000,
            command: "doc_read".to_owned(),
            is_write: false,
        });
        assert!(expired.is_empty());
        // Exact expiry boundary (`elapsed == window_ms`) expires the older touch.
        let mut boundary = AgentActivityTracker::new(10_000);
        assert!(
            boundary
                .record_and_check(AgentTouch {
                    doc_path: "guide.md".to_owned(),
                    target: None,
                    agent_name: "Claude Code".to_owned(),
                    timestamp_ms: 1_000,
                    command: "doc_read".to_owned(),
                    is_write: false,
                })
                .is_empty()
        );
        let at_edge = boundary.check(&AgentTouch {
            doc_path: "guide.md".to_owned(),
            target: None,
            agent_name: "Codex".to_owned(),
            timestamp_ms: 10_999,
            command: "doc_read".to_owned(),
            is_write: false,
        });
        assert_eq!(at_edge.len(), 1);
        let exact_expired = boundary.check(&AgentTouch {
            doc_path: "guide.md".to_owned(),
            target: None,
            agent_name: "Codex".to_owned(),
            timestamp_ms: 11_000,
            command: "doc_read".to_owned(),
            is_write: false,
        });
        assert!(exact_expired.is_empty());

        // Reading workspace_recent_touches_at prunes expired entries without any new agent call.
        let fake_ws = Path::new("/tmp/pica-test-prune-recent-touches-535");
        let _ = workspace_touch(
            fake_ws,
            5_000,
            AgentTouch {
                doc_path: "notes/example.md".to_owned(),
                target: None,
                agent_name: "Claude Code".to_owned(),
                timestamp_ms: 10_000,
                command: "doc_read".to_owned(),
                is_write: false,
            },
            true,
        );
        assert_eq!(workspace_recent_touches_at(fake_ws, 14_999).len(), 1);
        assert!(workspace_recent_touches_at(fake_ws, 15_000).is_empty());
    }
}
