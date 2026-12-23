//! Text, structural Markdown, formatting, and clipboard editing on [`WindowViewMut`].

use pica_buffer::{BufferOffset, SelectionSet};
use pica_editor::{ProjectionPolicy, commands};

use super::host::*;

impl WindowViewMut<'_> {
    /// Inserts plain text at the active pane's selections.
    ///
    /// An empty string deletes the selections, which is the editing half of
    /// cut; clipboard ownership belongs to the Rune integration. Ordinary text
    /// entry cancels any composition. Returns `false` without an active pane,
    /// when no edit applies, or on a failed commit. Commit errors are also
    /// available from [`Self::status`].
    pub fn insert_text(&mut self, text: &str) -> bool {
        self.ime_cancel();
        self.edit(|document, pane| commands::insert_text(document, pane, text))
    }

    /// Interactive typing with selection wrapping, closing-delimiter skip-over,
    /// and smart auto-pairing (freezes automatically during IME composition).
    pub fn smart_insert_text(&mut self, text: &str) -> bool {
        if self.is_read_only() {
            return false;
        }
        self.window.caret_affinity = None;
        let Some(id) = self.active_document() else {
            return false;
        };
        let Some(pane_id) = self.window.active_pane_id(id) else {
            return false;
        };
        let decision = self.workspace.document(id).and_then(|doc| {
            doc.pane(pane_id)
                .and_then(|p| commands::smart_insert_text(doc, p, text))
        });
        // Cancel any active IME composition only after core's smart-pair guard
        // has observed `pane.marked_range()`, preserving the composition freeze
        // while still clearing transient preedit before committing the text once.
        self.ime_cancel();
        match decision {
            Some(commands::SmartInput::Edit(tx)) => self.edit(|_, _| Some(tx)),
            Some(commands::SmartInput::MoveCaret(at)) => {
                if let Some(doc) = self.workspace.document_mut(id)
                    && let Some(pane) = doc.pane_mut(pane_id)
                {
                    pane.set_selections(SelectionSet::caret(at));
                    doc.break_undo_step();
                    self.sync_table_menu(id);
                    return true;
                }
                false
            }
            None => false,
        }
    }

    /// Applies Pica's Enter command (`Shift+Enter` inserts a soft continuation
    /// line break inside lists/quotes or `<br>` in tables; plain `Enter`
    /// advances/appends rows inside rendered 2D tables or continues Markdown structure).
    pub fn enter_interactive(&mut self, shift: bool) -> bool {
        if self.is_read_only() {
            return false;
        }
        if shift {
            return self.edit(commands::soft_enter);
        }
        if self.projection().is_some_and(ProjectionPolicy::is_rendered)
            && let Some(id) = self.active_document()
            && let Some(pane_id) = self.window.active_pane_id(id)
            && let Some(doc) = self.workspace.document_mut(id)
            && matches!(
                crate::rich_islands::table::table_enter_row(doc, pane_id),
                Ok(true)
            )
        {
            self.note_document_mutated(id);
            return true;
        }
        self.enter()
    }

    /// Applies Pica's Enter command to the active pane.
    pub fn enter(&mut self) -> bool {
        self.edit(commands::enter)
    }

    /// Escapes a trailing enclosed/structural Markdown block at the end of a
    /// Live Preview document into a fresh top-level paragraph in one undo step.
    pub fn leave_trailing_block(&mut self, trigger: commands::TrailingEscape) -> bool {
        if self.is_read_only() || self.window.composition.is_some() {
            return false;
        }
        self.edit(|doc, pane| commands::leave_trailing_block(doc, pane, trigger))
    }

    /// Applies Pica's pair-aware structure-aware Backspace command.
    pub fn smart_backspace(&mut self) -> bool {
        self.edit(commands::smart_backspace)
    }

    /// Applies Pica's structure-aware Backspace command to the active pane.
    #[cfg(test)]
    pub fn backspace(&mut self) -> bool {
        self.edit(commands::backspace)
    }

    /// Applies Pica's forward Delete command to the active pane.
    pub fn delete_forward(&mut self) -> bool {
        self.edit(commands::delete_forward)
    }

    /// Toggles an inline Markdown format (`Strong`, `Emphasis`, `Code`, `Strikethrough`).
    pub fn toggle_inline(&mut self, format: commands::InlineFormat) -> bool {
        self.ime_cancel();
        self.edit(|document, pane| commands::toggle_inline(document, pane, format))
    }

    /// Sets the heading level (`1..=6`) or demotes to paragraph (`0`).
    pub fn set_heading_level(&mut self, level: u8) -> bool {
        self.ime_cancel();
        self.edit(|document, pane| commands::set_heading_level(document, pane, level))
    }

    /// Inserts or wraps the primary selection in a Markdown link template
    /// via `pica-editor::commands::insert_link_template`, respecting code blocks,
    /// inline code, math, frontmatter, block markers, and existing links.
    pub fn insert_link_template(&mut self) -> bool {
        self.ime_cancel();
        self.edit(commands::insert_link_template)
    }

    /// Toggles the task list checkbox at `offset`.
    pub fn toggle_task_at(&mut self, offset: BufferOffset) -> bool {
        self.ime_cancel();
        self.edit(|document, pane| commands::toggle_task(document, pane, offset))
    }

    /// Toggles the task list checkbox on the line under the primary caret.
    pub fn toggle_task_at_caret(&mut self) -> bool {
        self.ime_cancel();
        self.edit(commands::toggle_task_at_caret)
    }

    /// Toggles an unordered bullet list (`- `) on the current line or selection.
    pub fn toggle_unordered_list(&mut self) -> bool {
        self.ime_cancel();
        self.edit(commands::toggle_unordered_list)
    }

    /// Toggles an ordered numbered list (`1. `) on the current line or selection.
    pub fn toggle_ordered_list(&mut self) -> bool {
        self.ime_cancel();
        self.edit(commands::toggle_ordered_list)
    }

    /// Toggles a GFM task list (`- [ ] `) on the current line or selection.
    pub fn toggle_task_list(&mut self) -> bool {
        self.ime_cancel();
        self.edit(commands::toggle_task_list)
    }

    /// Toggles a blockquote prefix (`> `) on the current line or selection.
    pub fn toggle_blockquote(&mut self) -> bool {
        self.ime_cancel();
        self.edit(commands::toggle_blockquote)
    }

    /// Inserts a GFM table with `rows` body rows and `cols` columns at the caret.
    pub fn insert_table(&mut self, rows: usize, cols: usize) -> bool {
        self.ime_cancel();
        self.edit(|document, pane| commands::insert_table(document, pane, rows, cols))
    }

    /// Inserts a fenced code block (optionally tagged with `language`) at the caret.
    pub fn insert_code_block(&mut self, language: &str) -> bool {
        self.ime_cancel();
        self.edit(|document, pane| commands::insert_code_block(document, pane, language))
    }

    /// Inserts a display math block (`$$ ... $$`) at the caret.
    pub fn insert_math_block(&mut self) -> bool {
        self.ime_cancel();
        self.edit(commands::insert_math_block)
    }

    /// Inserts a horizontal rule (`---`) at the caret.
    pub fn insert_horizontal_rule(&mut self) -> bool {
        self.ime_cancel();
        self.edit(commands::insert_horizontal_rule)
    }

    /// Updates the fenced code block language info string at the primary caret.
    pub fn set_code_block_language(&mut self, language: &str) -> bool {
        self.ime_cancel();
        self.edit(|document, pane| commands::set_code_block_language(document, pane, language))
    }

    /// Updates the fenced code block language info string for the fence containing `offset`.
    pub fn set_code_block_language_at(&mut self, offset: BufferOffset, language: &str) -> bool {
        self.ime_cancel();
        self.edit(|document, pane| {
            commands::set_code_block_language_at(document, pane, offset, language)
        })
    }

    /// Whether the active pane is locked in read-only reading mode.
    #[must_use]
    pub fn is_read_only(&self) -> bool {
        self.projection()
            .is_some_and(ProjectionPolicy::is_read_only)
    }

    /// Handles `Tab` / `Shift+Tab` structurally (table cell navigation, list
    /// indent/outdent, and code-block line indent/outdent) while protecting
    /// focused editor focus.
    ///
    /// When another non-editor control owns focus (`!editor_focused`), returns
    /// `false` so Rune's keyboard focus traversal continues to work across chrome
    /// controls. When the editable editor owns focus (`editor_focused`), preserves
    /// active IME composition without cancelling it and consumes `Tab`/`Shift+Tab`
    /// across lists, tables (including `(0, 0)` `Shift+Tab` and delimiter rows),
    /// code blocks, and ordinary paragraphs so Rune focus traversal never
    /// accidentally steals focus from the editor while writing.
    pub fn structural_tab(&mut self, shift: bool) -> bool {
        if !self.window.editor_focused || self.is_read_only() {
            return false;
        }
        self.window.caret_affinity = None;
        let Some(id) = self.active_document() else {
            return false;
        };
        let Some(pane_id) = self.window.active_pane_id(id) else {
            return false;
        };
        let (is_composing, in_table, in_code) = self
            .workspace
            .document(id)
            .and_then(|doc| {
                let pane = doc.pane(pane_id)?;
                let composing = pane.marked_range().is_some();
                let head = pane.selections().primary().range().start;
                let mut table = false;
                let mut code = false;
                if let Some(top) = doc.syntax().top_level_block_at(head) {
                    let mut cur = top;
                    loop {
                        match cur.kind() {
                            pica_markdown::SyntaxKind::Table => table = true,
                            pica_markdown::SyntaxKind::FencedCodeBlock
                            | pica_markdown::SyntaxKind::IndentedCodeBlock => code = true,
                            _ => {}
                        }
                        let end = cur.range().end;
                        let next = cur
                            .child_nodes()
                            .find(|c| c.range().start <= head && head < c.range().end)
                            .or_else(|| {
                                (head == end)
                                    .then(|| cur.child_nodes().last())
                                    .flatten()
                                    .filter(|c| c.range().end == head)
                            });
                        match next {
                            Some(n) => cur = n,
                            None => break,
                        }
                    }
                }
                Some((composing, table, code))
            })
            .unwrap_or((false, false, false));
        if is_composing {
            return true;
        }
        let is_live_table = self.projection().is_some_and(ProjectionPolicy::is_rendered);
        if let Some(document) = self.workspace.document_mut(id) {
            let nav_result = if is_live_table {
                crate::rich_islands::table::table_tab_or_append_row(document, pane_id, shift)
            } else {
                let dir = if shift {
                    pica_editor::TableNavigation::Previous
                } else {
                    pica_editor::TableNavigation::Next
                };
                crate::rich_islands::table::navigate_table(document, pane_id, dir)
            };
            if matches!(nav_result, Ok(true)) {
                self.note_document_mutated(id);
                return true;
            }
        }
        if in_table {
            return true;
        }
        if in_code {
            let _ = self.edit(|doc, pane| commands::indent_code_block(doc, pane, shift));
            return true;
        }
        let _ = if shift {
            self.edit(commands::outdent)
        } else {
            self.edit(commands::indent)
        };
        true
    }

    /// Formats the active Markdown document as one atomic undo step when the
    /// `formatter` plugin is enabled, emitting unified top-of-document feedback.
    #[cfg(test)]
    pub fn format_document(&mut self) -> bool {
        self.format_document_with_tx(None)
    }

    /// Formats the active Markdown document when the `formatter` plugin is enabled,
    /// scheduling top-center micro-toast auto-dismiss immediately when `tx` is supplied.
    pub fn format_document_with_tx(&mut self, tx: Option<&mut rune::Tx>) -> bool {
        let enabled = self
            .window
            .settings_panel
            .applied_settings()
            .plugins
            .enabled(pica_workbench::plugins::ids::FORMATTER);
        if !enabled {
            return false;
        }
        let Some(doc_id) = self.active_document() else {
            return false;
        };
        let now = tx
            .as_deref()
            .map_or_else(|| self.window.sub.toasts.last_clock(), |t| t.clock());
        if self.is_read_only() {
            self.window
                .sub
                .toasts
                .push_info(crate::i18n::tr("shell.format_read_only"), now, tx);
            return false;
        }
        self.ime_cancel();
        let changed = self.edit(pica_editor::format::format_document);
        if changed {
            self.window
                .sub
                .toasts
                .push_success(crate::i18n::tr("shell.formatted"), now, tx);
        } else {
            self.window
                .sub
                .toasts
                .push_info(crate::i18n::tr("shell.format_unchanged"), now, tx);
        }
        if changed {
            let file_name = self
                .workspace
                .document_path(doc_id)
                .map_or_else(|| "Markdown".to_owned(), |p| p.file_name().to_owned());
            let title = crate::i18n::tr_fmt!("tasks.format_task_title", file => file_name.clone());
            self.window.sub.tasks.record_completed_with_actor(
                pica_workbench::tasks::TaskKind::Format,
                pica_workbench::tasks::Scope::Document(doc_id),
                pica_workbench::tasks::TaskActor::Formatter,
                title,
                pica_workbench::tasks::Completion::Succeeded,
                String::new(),
                Vec::new(),
                Vec::new(),
                false,
            );
        }
        changed
    }

    /// Toggles the frontmatter `draft` flag when `workspace_tools` is enabled.
    pub fn toggle_frontmatter_draft(&mut self) -> bool {
        if self.is_read_only() {
            return false;
        }
        let enabled = self
            .window
            .settings_panel
            .applied_settings()
            .plugins
            .enabled(pica_workbench::plugins::ids::WORKSPACE_TOOLS);
        if !enabled {
            return false;
        }
        let Some(id) = self.active_document() else {
            return false;
        };
        self.ime_cancel();
        let Some(pane_id) = self.window.active_pane_id(id) else {
            return false;
        };
        let Some(document) = self.workspace.document_mut(id) else {
            return false;
        };
        let next_draft = !crate::rich_islands::frontmatter::inspect_frontmatter(document)
            .is_some_and(|card| matches!(card.draft, pica_editor::FrontmatterDraft::Draft));
        match crate::rich_islands::frontmatter::set_frontmatter_draft(
            document,
            Some(pane_id),
            next_draft,
        ) {
            Ok(changed) => {
                if changed {
                    self.note_document_mutated(id);
                }
                changed
            }
            Err(error) => {
                self.window.status = Some(error.user_message());
                false
            }
        }
    }

    /// Copies the active selection(s) as both Markdown (`text/plain`) and HTML (`text/html`).
    pub fn copy_clipboard(&self, tx: &mut rune::Tx) -> bool {
        let Some(id) = self.active_document() else {
            return false;
        };
        let Some((document, pane)) = self.document_and_pane(id) else {
            return false;
        };
        let is_markdown = self.document_path(id).is_none_or(|path| path.is_markdown());
        crate::clipboard::copy_selection(document, pane, is_markdown, tx).is_some()
    }

    /// Cuts the active selection(s) as rich Markdown + HTML.
    pub fn cut_clipboard(&mut self, tx: &mut rune::Tx) -> bool {
        if self.is_read_only() {
            return false;
        }
        if !self.copy_clipboard(tx) {
            return false;
        }
        self.cut_selection()
    }

    /// Pastes a rich [`rune::ClipboardContent`] following GPUI priority:
    /// image bytes (when `note_media` is enabled) -> HTML in Live mode -> plain text.
    /// Returns encoded PNG bytes if the host should run background `MediaImportHost`.
    pub fn paste_clipboard(&mut self, content: &rune::ClipboardContent) -> Option<Vec<u8>> {
        let plain_only = std::mem::take(&mut self.window.sub.pending_plain_paste);
        if self.is_read_only() {
            return None;
        }
        let id = self.active_document()?;
        self.ime_cancel();
        let pane_id = self.window.active_pane_id(id)?;
        let is_markdown = self.document_path(id).is_none_or(|path| path.is_markdown());
        let note_media_enabled = self
            .window
            .settings_panel
            .applied_settings()
            .plugins
            .enabled(pica_workbench::plugins::ids::NOTE_MEDIA);
        let outcome = {
            let (document, pane) = self.document_and_pane(id)?;
            if plain_only {
                crate::clipboard::resolve_plain_paste(document, pane, content)
            } else {
                crate::clipboard::resolve_paste(
                    document,
                    pane,
                    pane.projection(),
                    is_markdown,
                    note_media_enabled,
                    content,
                )
            }
        };
        match outcome {
            crate::clipboard::PasteOutcome::ImportImagePng(bytes) => Some(bytes),
            crate::clipboard::PasteOutcome::Transaction {
                transaction,
                warning,
            } => {
                let timestamp = self.timestamp();
                if let Some(document) = self.workspace.document_mut(id) {
                    let expected = document.revision();
                    match document.commit(Some(pane_id), &transaction, Some(expected), timestamp) {
                        Ok(_) => {
                            self.window.status = warning;
                            self.note_document_mutated(id);
                        }
                        Err(error) => {
                            self.window.status =
                                Some(format!("could not paste {}: {error}", self.path_text(id)));
                        }
                    }
                }
                None
            }
            crate::clipboard::PasteOutcome::Empty => None,
        }
    }
}
