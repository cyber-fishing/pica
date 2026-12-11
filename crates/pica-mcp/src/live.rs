//! Live-only editor context, navigation effects, and human-approved background
//! export jobs. This module is UI-framework-free: the desktop captures plain
//! buffer state and executes the returned reveal.

use std::ops::Range;

use pica_buffer::{BufferOffset, SelectionSet, TextSource};
use pica_markdown::outline;
use pica_workspace::{DocumentId, WorkspacePath};
use serde_json::{Value, json};

use crate::server::McpServer;

mod export;
pub use export::{ExportApprovalJob, ExportApprovalResult};

/// A validated navigation request returned to the desktop host. It contains no
/// UI entity and never changes the document or its revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RevealRequest {
    /// The sandboxed document path, already opened through the document gate.
    pub path: WorkspacePath,
    /// A valid UTF-8 buffer boundary to select and reveal.
    pub offset: BufferOffset,
}

impl McpServer {
    /// Marks this server as hosted by a desktop. A headless server never calls
    /// this, so Live-only tools are not exposed there.
    pub fn enable_live(&mut self) {
        self.live = true;
    }

    /// Captures the active pane's plain buffer state for the next Live calls.
    /// The text remains in the document `Rope`; only selected slices and small
    /// JSON metadata are copied into this context snapshot.
    pub fn set_live_editor(
        &mut self,
        document: DocumentId,
        selections: &SelectionSet,
        visible_lines: Option<Range<u64>>,
    ) {
        let Some(session) = self.workspace.document(document) else {
            self.editor_context = None;
            return;
        };
        let Some(path) = self.workspace.document_path(document).cloned() else {
            self.editor_context = None;
            return;
        };
        let primary = selections.primary();
        let selected_text = session.text().slice(primary.range()).to_string();
        let headings = outline(session.syntax(), session.text());
        let sections = crate::sections::sections(&headings, session.text().end());
        let chain =
            crate::tools::doc_read_multimodal::heading_chain_at(&headings, &sections, primary.head);
        let section_slug = chain.last().map(|heading| heading.slug.clone());
        let heading_breadcrumbs: Vec<Value> = chain
            .iter()
            .map(|h| {
                json!({
                    "level": h.level,
                    "title": h.title,
                    "slug": h.slug,
                })
            })
            .collect();
        let active_section_range = headings
            .iter()
            .zip(&sections)
            .filter(|(heading, section)| {
                heading.range.start <= primary.head && primary.head < section.range.end
            })
            .map(|(_, section)| section.range.clone())
            .next_back()
            .unwrap_or_else(|| BufferOffset::ZERO..session.text().end());

        // Surrounding CST blocks: up to 2 before + current block + up to 2 after.
        let mut surrounding_blocks = Vec::new();
        let syntax = session.syntax();
        let block_count = syntax.top_level_count();
        if block_count > 0 {
            let cur_idx = syntax
                .top_level_index_at(primary.head)
                .unwrap_or_else(|| block_count.saturating_sub(1));
            let win_start = cur_idx.saturating_sub(2);
            let win_end = (cur_idx + 3).min(block_count);
            for idx in win_start..win_end {
                if let Some(node) = syntax.top_level_block(idx) {
                    if node.kind() == pica_markdown::SyntaxKind::BlankLines {
                        continue;
                    }
                    let nr = node.range();
                    let raw = session.text().slice(nr.clone()).to_string();
                    let preview: String = raw.chars().take(800).collect();
                    surrounding_blocks.push(json!({
                        "block_index": idx,
                        "kind": crate::tools::doc_read_multimodal::block_kind_label(node.kind()),
                        "is_current": idx == cur_idx,
                        "range": crate::sections::range_json(&nr),
                        "text": preview,
                    }));
                }
            }
        }

        let nearby_media = crate::tools::doc_read_multimodal::extract_images_in_range(
            self.workspace.root(),
            &path,
            session.text(),
            syntax,
            active_section_range,
        );

        let revision = self.ledger.token(document, session.revision());
        let range = primary.range();
        self.editor_context = Some(json!({
            "path": path.to_string(),
            "revision": revision.get(),
            "cursor": primary.head.get(),
            "selection": {
                "start": range.start.get(),
                "end": range.end.get(),
            },
            "selected_text": selected_text,
            "section_slug": section_slug,
            "heading_breadcrumbs": heading_breadcrumbs,
            "surrounding_blocks": surrounding_blocks,
            "nearby_media": nearby_media,
            "active_inline_changes": 0,
            "visible_lines": visible_lines.map(|range| json!({
                "start": range.start,
                "end": range.end,
                "basis": "1-based, half-open",
            })),
        }));
    }

    /// Updates the `active_inline_changes` count on the current Live editor context.
    pub fn set_live_editor_inline_changes(&mut self, count: usize) {
        if let Some(Value::Object(map)) = self.editor_context.as_mut() {
            map.insert("active_inline_changes".to_owned(), json!(count));
        }
    }

    /// Clears the active context when the workbench has no active editor.
    pub fn clear_live_editor(&mut self) {
        self.editor_context = None;
    }

    /// Takes the navigation effect produced by `editor_reveal`.
    pub fn take_reveal(&mut self) -> Option<RevealRequest> {
        self.pending_reveal.take()
    }
}
