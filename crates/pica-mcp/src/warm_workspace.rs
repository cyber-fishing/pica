//! Shared warm workspace wrapper for persistent headless hosts (`pica daemon` and
//! `pica-desktop --serve`).
//!
//! Keeps one [`McpServer`], [`WorkspaceIndex`], and bounded warm [`ParsedSearchDoc`]
//! cache in memory without duplicating sync/cache/command logic across crates.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use pica_workspace::{
    DiskState, FileChanges, WorkspaceConfig, WorkspaceIndex, WorkspacePath, WorkspaceSession,
};
use serde_json::{Value, json};

use crate::{
    McpServer, ParsedSearchDoc, ServerConfig, ToolFailure, WriteMode, search_structured_in_memory,
};

/// Maximum number of documents kept eagerly parsed in memory for whole-workspace search.
pub const MAX_WARM_DOCS: usize = 512;

/// Maximum total text bytes kept eagerly parsed in memory for whole-workspace search (64 MiB).
pub const MAX_WARM_BYTES: usize = 64 << 20;

/// Unredacted workspace event emitted by [`WarmWorkspace`] after file sync or write commands.
#[derive(Clone, Debug, PartialEq)]
pub struct WarmWorkspaceEvent {
    /// Event topic name (`workspace_rescan`, `file_changed`, `document_renamed`, `document_saved`).
    pub name: &'static str,
    /// Event JSON payload fields (hosts redact sensitive fields before publishing).
    pub payload: Value,
}

/// Returns `true` when `command` mutates workspace documents and should refresh index/cache state.
#[must_use]
pub fn is_write_command(command: &str) -> bool {
    matches!(
        command,
        "doc_create"
            | "doc_edit_section"
            | "doc_apply_edits"
            | "doc_update_frontmatter"
            | "doc_apply_lint_fixes"
            | "doc_apply_quickfix"
            | "doc_format"
            | "doc_edit_table"
            | "doc_rename"
            | "workspace_apply_safe_fixes"
    )
}

/// Stateful warm workspace backing `pica daemon` and `pica-desktop --serve`.
pub struct WarmWorkspace {
    root: PathBuf,
    mcp: McpServer,
    index: WorkspaceIndex,
    cached_docs: BTreeMap<WorkspacePath, ParsedSearchDoc>,
    cached_bytes: usize,
    max_warm_docs: usize,
    max_warm_bytes: usize,
}

impl WarmWorkspace {
    /// Opens a warm workspace using [`MAX_WARM_DOCS`] and [`MAX_WARM_BYTES`].
    pub fn open(root: PathBuf) -> Result<Self, pica_workspace::WorkspaceError> {
        Self::open_with_limits(root, MAX_WARM_DOCS, MAX_WARM_BYTES)
    }

    /// Opens a warm workspace with explicit cache limits.
    pub fn open_with_limits(
        root: PathBuf,
        max_warm_docs: usize,
        max_warm_bytes: usize,
    ) -> Result<Self, pica_workspace::WorkspaceError> {
        let session = WorkspaceSession::open(&root, WorkspaceConfig::default())?;
        let index = session.workspace_index();
        let mcp = McpServer::new(
            session,
            ServerConfig {
                mode: WriteMode::AutoApply,
                max_cached_documents: max_warm_docs,
                ..ServerConfig::default()
            },
        );
        let mut warm = Self {
            root,
            mcp,
            index,
            cached_docs: BTreeMap::new(),
            cached_bytes: 0,
            max_warm_docs,
            max_warm_bytes,
        };
        warm.populate_all_docs();
        Ok(warm)
    }

    /// Returns the canonical workspace root path.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Returns the number of currently cached parsed documents.
    #[must_use]
    pub fn cached_docs_len(&self) -> usize {
        self.cached_docs.len()
    }

    /// Returns total bytes across cached parsed documents.
    #[must_use]
    pub fn cached_bytes(&self) -> usize {
        self.cached_bytes
    }

    /// Clears and rebuilds the warm parsed-document cache when the whole workspace fits.
    ///
    /// On workspaces exceeding `max_warm_docs`, eagerly parsing a partial prefix can never
    /// satisfy the full-corpus search precondition (`cached_docs.len() == index.len()`), so
    /// skip eager opens to avoid wasted startup I/O and RAM.
    pub fn populate_all_docs(&mut self) {
        self.cached_docs.clear();
        self.cached_bytes = 0;
        if self.index.len() > self.max_warm_docs {
            return;
        }
        let paths: Vec<WorkspacePath> = self.index.documents().map(|d| d.path().clone()).collect();
        for path in paths {
            if self.cached_docs.len() >= self.max_warm_docs
                || self.cached_bytes >= self.max_warm_bytes
            {
                break;
            }
            self.refresh_cached_doc(&path);
        }
    }

    /// Refreshes one document entry in the warm cache while honoring capacity caps.
    pub fn refresh_cached_doc(&mut self, path: &WorkspacePath) {
        let existing = self.mcp.workspace().find_open(path);
        let opened = match self.mcp.workspace_mut().open_document(path) {
            Ok(id) => match self.mcp.workspace_mut().reconcile_with_disk(id) {
                Ok(DiskState::Unchanged | DiskState::Diverged) => Some(id),
                Ok(DiskState::Reloaded(fresh)) => Some(fresh),
                Err(_) => {
                    let _ = self.mcp.workspace_mut().close_document(id);
                    None
                }
            },
            Err(_) => {
                if let Some(id) = existing {
                    let _ = self.mcp.workspace_mut().close_document(id);
                }
                None
            }
        };
        let Some(doc) = opened.and_then(|id| self.mcp.workspace().document(id)) else {
            if let Some(old) = self.cached_docs.remove(path) {
                self.cached_bytes = self.cached_bytes.saturating_sub(old.rope.len());
            }
            return;
        };
        let already_cached = self.cached_docs.contains_key(path);
        let parsed = ParsedSearchDoc::from_parts(doc.text().clone(), doc.syntax().clone());
        let bytes = parsed.rope.len();
        let old_bytes = self.cached_docs.get(path).map_or(0, |old| old.rope.len());
        let projected_bytes = self
            .cached_bytes
            .saturating_sub(old_bytes)
            .saturating_add(bytes);
        if (!already_cached && self.cached_docs.len() >= self.max_warm_docs)
            || projected_bytes > self.max_warm_bytes
        {
            if let Some(old) = self.cached_docs.remove(path) {
                self.cached_bytes = self.cached_bytes.saturating_sub(old.rope.len());
            }
            return;
        }
        self.cached_bytes = projected_bytes;
        self.cached_docs.insert(path.clone(), parsed);
    }

    /// Polls native file events, updates the index/cache, and returns emitted events.
    pub fn sync_file_events(&mut self) -> Vec<WarmWorkspaceEvent> {
        let update = self.mcp.workspace_mut().poll_file_events();
        match update.changes {
            FileChanges::None => Vec::new(),
            FileChanges::Rescan => {
                let snapshot = self.mcp.workspace().snapshot();
                self.index = snapshot.index();
                self.populate_all_docs();
                vec![WarmWorkspaceEvent {
                    name: "workspace_rescan",
                    payload: json!({}),
                }]
            }
            FileChanges::Paths(paths) => {
                let changes = FileChanges::Paths(paths.clone());
                let snapshot = self.mcp.workspace().snapshot();
                self.index.apply_changes(&snapshot, &changes);
                let mut changed_strs = Vec::new();
                for p in &paths {
                    changed_strs.push(p.as_str().to_owned());
                    if p.is_markdown() {
                        self.refresh_cached_doc(p);
                    }
                }
                vec![WarmWorkspaceEvent {
                    name: "file_changed",
                    payload: json!({ "paths": changed_strs }),
                }]
            }
        }
    }

    /// Executes one semantic command using the warm cache when valid and emits write events.
    pub fn execute(
        &mut self,
        command: &str,
        mut args: Value,
        client: &str,
        mode: Option<&str>,
    ) -> (Result<Value, ToolFailure>, Vec<WarmWorkspaceEvent>) {
        if command == "workspace_search_structured" && self.cached_docs.len() == self.index.len() {
            let outcome = search_structured_in_memory(
                &self.root,
                &self.cached_docs,
                &self.index.skipped,
                &args,
            )
            .map(|mut data| {
                if let Some(obj) = data.as_object_mut() {
                    obj.insert("cached".to_owned(), Value::Bool(true));
                }
                data
            });
            return (outcome, Vec::new());
        }

        let effective_mode = mode.and_then(WriteMode::parse);
        let is_dry_run = args
            .get("dry_run")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        if let Some(obj) = args.as_object_mut()
            && obj.get("expected_revision").is_some_and(Value::is_null)
            && let Some(path) = obj.get("path").and_then(Value::as_str).map(str::to_owned)
            && let Ok(read) = self.mcp.execute_command(
                client,
                "doc_read",
                json!({ "path": path }),
                effective_mode,
            )
            && let Some(rev) = read.get("revision").and_then(Value::as_u64)
        {
            obj.insert("expected_revision".to_owned(), json!(rev));
        }

        let affected_path = args
            .get("path")
            .or_else(|| args.get("from_path"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let rename_to = args
            .get("to_path")
            .and_then(Value::as_str)
            .map(str::to_owned);

        let mut events = Vec::new();
        let outcome = self
            .mcp
            .execute_command(client, command, args, effective_mode)
            .map(|mut data| {
                if command == "doc_outline"
                    && let Some(ref p) = affected_path
                    && let Ok(rel) = self.mcp.workspace().resolve(p)
                    && (self.cached_docs.contains_key(&rel)
                        || self.mcp.workspace().find_open(&rel).is_some())
                    && let Some(obj) = data.as_object_mut()
                {
                    obj.insert("cached".to_owned(), Value::Bool(true));
                }
                if !is_dry_run && is_write_command(command) {
                    if command == "doc_rename" {
                        let snapshot = self.mcp.workspace().snapshot();
                        self.index = snapshot.index();
                        self.populate_all_docs();
                        events.push(WarmWorkspaceEvent {
                            name: "document_renamed",
                            payload: json!({
                                "from": affected_path,
                                "to": rename_to,
                                "client": client,
                            }),
                        });
                    } else if let Some(ref p) = affected_path
                        && let Ok(rel) = self.mcp.workspace().resolve(p)
                    {
                        let mut set = BTreeSet::new();
                        set.insert(rel.clone());
                        let snapshot = self.mcp.workspace().snapshot();
                        self.index
                            .apply_changes(&snapshot, &FileChanges::Paths(set));
                        self.refresh_cached_doc(&rel);
                        events.push(WarmWorkspaceEvent {
                            name: "document_saved",
                            payload: json!({
                                "path": rel.as_str(),
                                "command": command,
                                "client": client,
                            }),
                        });
                    }
                }
                data
            });
        (outcome, events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_workspace_uses_warm_cache_and_emits_write_events() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a.md"), "# Alpha\n\nneedle token\n").expect("write a");
        let mut warm = WarmWorkspace::open(dir.path().to_path_buf()).expect("open");
        assert_eq!(warm.cached_docs_len(), 1);
        assert!(warm.cached_bytes() > 0);

        let (search, events) = warm.execute(
            "workspace_search_structured",
            json!({ "query": "needle" }),
            "test",
            None,
        );
        assert!(events.is_empty());
        assert_eq!(search.expect("search")["cached"], true);

        let (outline, _) = warm.execute("doc_outline", json!({ "path": "a.md" }), "test", None);
        assert_eq!(outline.expect("outline")["cached"], true);

        let (formatted, write_events) = warm.execute(
            "doc_format",
            json!({ "path": "a.md", "expected_revision": Value::Null, "level": 1 }),
            "test",
            None,
        );
        formatted.expect("doc_format");
        assert!(is_write_command("doc_format"));
        assert_eq!(write_events.len(), 1);
        assert_eq!(write_events[0].name, "document_saved");
    }

    #[test]
    fn large_workspace_skips_eager_open_and_still_serves_search() {
        let dir = tempfile::tempdir().expect("tempdir");
        for i in 0..5 {
            std::fs::write(
                dir.path().join(format!("n{i}.md")),
                format!("# N{i}\nhit{i}\n"),
            )
            .expect("write");
        }
        let mut warm = WarmWorkspace::open_with_limits(dir.path().to_path_buf(), 2, MAX_WARM_BYTES)
            .expect("open");
        assert_eq!(warm.cached_docs_len(), 0);
        assert_eq!(warm.cached_bytes(), 0);

        let (search, _) = warm.execute(
            "workspace_search_structured",
            json!({ "query": "hit3" }),
            "test",
            None,
        );
        let data = search.expect("search");
        assert!(data.get("cached").is_none());
        assert!(data.to_string().contains("n3.md"));
    }
}
