//! Editing: commands, undo and redo, and the clipboard. Every edit goes
//! through a `pica_editor::commands` function and the session's commit; when
//! a command returns `None` nothing happens (no fallback edit).

use gpui::{Context, PathPromptOptions, Window};
use pica_buffer::{Revision, Rope, TextSource, Timestamp, Transaction, UndoPolicy};
use pica_editor::commands::{self, InlineFormat};
use pica_editor::{
    DocumentSession, PaneState, ProjectionPolicy, SessionError, TableMove, TableNavPolicy,
    TableNavigation, TableOp,
};
use pica_markdown::{HtmlOptions, SyntaxTree, render_html};

use super::import::ImportBatch;
use super::{EditorEvent, EditorView};

/// A command's result: the transaction to commit, if it applies.
type Command<'a> = &'a dyn Fn(&DocumentSession, &PaneState) -> Option<Transaction>;

impl EditorView {
    pub(crate) fn timestamp(&self) -> Timestamp {
        Timestamp::from_millis(
            u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX),
        )
    }

    /// Runs a pure command on the current document and commits its result.
    /// Returns `true` when something was committed.
    pub(crate) fn run(&mut self, command: Command<'_>, cx: &mut Context<Self>) -> bool {
        let transaction = {
            let Some(document) = self.model.read(cx).document(self.doc) else {
                return false;
            };
            let Some(pane) = document.pane(self.pane) else {
                return false;
            };
            command(document, pane)
        };
        transaction.is_some_and(|transaction| self.commit(&transaction, cx))
    }

    /// Commits `transaction` for this pane, then keeps the caret in view and
    /// announces [`EditorEvent::Edited`].
    pub(crate) fn commit(&mut self, transaction: &Transaction, cx: &mut Context<Self>) -> bool {
        self.commit_inner(transaction, None, cx).unwrap_or(false)
    }

    pub(super) fn commit_inner(
        &mut self,
        transaction: &Transaction,
        expected_revision: Option<Revision>,
        cx: &mut Context<Self>,
    ) -> Result<bool, SessionError> {
        let (doc, pane, at) = (self.doc, self.pane, self.timestamp());
        let Some(result) = self.model.update(cx, |model, cx| {
            model.update_document(doc, cx, |document| {
                document.commit(Some(pane), transaction, expected_revision, at)
            })
        }) else {
            return Ok(false);
        };
        result?;
        self.after_edit(cx);
        Ok(true)
    }

    /// Drops the cached layouts waiting on an async result from both the
    /// active and the inactive projection cache. A result that completes
    /// while the other projection is shown must not leave its placeholder
    /// in the inactive cache, where nothing would ask for it again (#56).
    pub(crate) fn evict_waiting(&mut self, stale: impl Fn(&crate::canvas::BlockLayout) -> bool) {
        let inactive = self.inactive_cache.as_mut().map(|(_, cache)| cache);
        self.cache.evict_waiting(inactive, stale);
    }

    /// The bookkeeping shared by every text change made through this view.
    pub(crate) fn after_edit(&mut self, cx: &mut Context<Self>) {
        self.goal_x = None;
        self.players.focus(None);
        self.reset_blink();
        let head = self.selections(cx).primary().head;
        self.reveal(head, cx);
        cx.emit(EditorEvent::Edited);
        cx.emit(EditorEvent::SelectionChanged);
    }

    pub(crate) fn navigate_table(
        &mut self,
        navigation: TableNavigation,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.is_markdown(cx) {
            return false;
        }
        let selections = self.selections(cx);
        if selections.selections().len() != 1 || !selections.primary().is_empty() {
            return false;
        }
        let target = self.model.read(cx).document(self.doc).and_then(|document| {
            TableNavPolicy::resolve(
                document.text(),
                document.syntax(),
                selections.primary().head,
                navigation,
            )
        });
        match target {
            Some(target) => self.take_table_move(target, cx),
            None => false,
        }
    }

    /// Puts the caret where a table move goes: at its offset, or into the
    /// missing cell its transaction adds (committed as one undo step).
    pub(crate) fn take_table_move(&mut self, target: TableMove, cx: &mut Context<Self>) -> bool {
        match target {
            TableMove::Caret(target) => {
                self.set_selections(pica_buffer::SelectionSet::caret(target), cx);
                self.goal_x = None;
                self.reveal(target, cx);
                true
            }
            TableMove::Fill(transaction) => self.commit(&transaction, cx),
        }
    }

    /// Writes the standard frontmatter `draft` field as one undoable edit.
    /// Unlike a source replacement, this preserves unrelated YAML/TOML bytes.
    pub fn set_draft(
        &mut self,
        draft: bool,
        cx: &mut Context<Self>,
    ) -> Result<bool, pica_editor::FrontmatterError> {
        if !self.is_markdown(cx) || self.marked_range(cx).is_some() {
            return Ok(false);
        }
        let transaction = {
            let Some(document) = self.model.read(cx).document(self.doc) else {
                return Ok(false);
            };
            pica_editor::frontmatter_set_draft(document.syntax(), document.text(), draft)
        };
        match transaction {
            Ok(Some(transaction)) => Ok(self.commit(&transaction, cx)),
            Ok(None) => Ok(false),
            Err(error) => {
                self.report_frontmatter_error(&error, cx);
                Err(error)
            }
        }
    }

    fn report_frontmatter_error(
        &self,
        error: &pica_editor::FrontmatterError,
        cx: &mut Context<Self>,
    ) {
        cx.emit(EditorEvent::OperationFailed {
            message: match error {
                pica_editor::FrontmatterError::InvalidDraft => {
                    crate::i18n::tr("frontmatter.invalid_draft").to_string()
                }
                _ => crate::i18n::tr("frontmatter.invalid_metadata").to_string(),
            },
        });
    }

    /// Toggles the draft state; a document without frontmatter gets a minimal
    /// standard YAML block. Unknown existing values are never guessed away.
    pub fn toggle_draft(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Result<bool, pica_editor::FrontmatterError> {
        if !self.is_markdown(cx) {
            return Ok(false);
        }
        let state = {
            let Some(document) = self.model.read(cx).document(self.doc) else {
                return Ok(false);
            };
            if pica_editor::has_frontmatter(document.syntax()) {
                Some(
                    pica_editor::frontmatter_metadata(document.syntax(), document.text())
                        .map(|metadata| pica_editor::frontmatter_draft(&metadata))
                        .ok_or(pica_editor::FrontmatterError::InvalidExisting),
                )
            } else {
                None
            }
        };
        let next = match state {
            None | Some(Ok(pica_editor::FrontmatterDraft::Ready)) => true,
            Some(Ok(pica_editor::FrontmatterDraft::Draft)) => false,
            Some(Ok(pica_editor::FrontmatterDraft::Unknown)) => {
                let error = pica_editor::FrontmatterError::InvalidDraft;
                self.report_frontmatter_error(&error, cx);
                return Err(error);
            }
            Some(Err(error)) => {
                self.report_frontmatter_error(&error, cx);
                return Err(error);
            }
        };
        self.set_draft(next, cx)
    }

    /// Applies one CST-backed structural table operation at the primary caret.
    /// The transaction is committed once and remains one Undo step.
    pub fn apply_table_op(
        &mut self,
        operation: TableOp,
        cx: &mut Context<Self>,
    ) -> Result<bool, pica_editor::TableError> {
        if !self.is_markdown(cx) {
            return Ok(false);
        }
        let transaction = {
            let Some(document) = self.model.read(cx).document(self.doc) else {
                return Ok(false);
            };
            let Some(pane) = document.pane(self.pane) else {
                return Ok(false);
            };
            let head = pane.selections().primary().head;
            let Some(table) = pica_editor::TableView::at(document.syntax(), head) else {
                return Ok(false);
            };
            pica_editor::table_rewrite(document.text(), document.syntax(), &table, &operation)?
        };
        Ok(self.commit(&transaction, cx))
    }

    pub(crate) fn backspace(&mut self, cx: &mut Context<Self>) {
        self.run(&commands::backspace, cx);
    }

    pub(crate) fn delete_forward(&mut self, cx: &mut Context<Self>) {
        self.run(&commands::delete_forward, cx);
    }

    pub(crate) fn enter(&mut self, cx: &mut Context<Self>) {
        if self.is_markdown(cx) {
            self.run(&commands::enter, cx);
        } else {
            self.type_text("\n", None, cx);
        }
    }

    /// Tab: indents list items; anywhere else it types a tab.
    pub(crate) fn indent(&mut self, cx: &mut Context<Self>) {
        if self.marked_range(cx).is_some() {
            return;
        }
        if !self.is_markdown(cx) {
            self.type_text("\t", None, cx);
            return;
        }
        if self.navigate_table(TableNavigation::Next, cx) {
            return;
        }
        if !self.run(&commands::indent, cx) {
            self.run(
                &|session, pane| commands::insert_text(session, pane, "\t"),
                cx,
            );
        }
    }

    pub(crate) fn outdent(&mut self, cx: &mut Context<Self>) {
        if self.marked_range(cx).is_some() {
            return;
        }
        if self.navigate_table(TableNavigation::Previous, cx) {
            return;
        }
        self.run(&commands::outdent, cx);
    }

    pub(crate) fn toggle(&mut self, format: InlineFormat, cx: &mut Context<Self>) {
        if !self.is_markdown(cx) {
            return;
        }
        self.run(
            &|session, pane| commands::toggle_inline(session, pane, format),
            cx,
        );
    }

    pub(crate) fn set_heading(&mut self, level: u8, cx: &mut Context<Self>) {
        if !self.is_markdown(cx) {
            return;
        }
        self.run(
            &|session, pane| commands::set_heading_level(session, pane, level),
            cx,
        );
    }

    /// Format Document: one transaction, so one Undo step.
    pub(crate) fn format_document(&mut self, cx: &mut Context<Self>) {
        self.format_document_changed(cx);
    }

    pub(crate) fn format_document_changed(&mut self, cx: &mut Context<Self>) -> bool {
        crate::official_plugins::FORMATTER.enabled(cx)
            && self.is_markdown(cx)
            && self.run(&pica_editor::format::format_document, cx)
    }

    pub(crate) fn undo(&mut self, cx: &mut Context<Self>) {
        self.history_step(true, cx);
    }

    pub(crate) fn redo(&mut self, cx: &mut Context<Self>) {
        self.history_step(false, cx);
    }

    fn history_step(&mut self, undo: bool, cx: &mut Context<Self>) {
        if self.marked_range(cx).is_some() {
            return;
        }
        let (doc, pane) = (self.doc, self.pane);
        let available = self.model.read(cx).document(doc).is_some_and(|document| {
            if undo {
                document.can_undo()
            } else {
                document.can_redo()
            }
        });
        if !available {
            return;
        }
        let changed = self
            .model
            .update(cx, |model, cx| {
                model.update_document(doc, cx, |document| {
                    if undo {
                        document.undo(Some(pane))
                    } else {
                        document.redo(Some(pane))
                    }
                })
            })
            .is_some_and(|result| matches!(result, Ok(Some(_))));
        if changed {
            self.after_edit(cx);
        }
    }

    /// The exact selected Markdown and its semantic HTML rendering, both made
    /// by the product's one parser. Multiple selections remain LF-separated.
    fn selected_clipboard(&self, cx: &Context<Self>) -> Option<(String, String)> {
        let document = self.model.read(cx).document(self.doc)?;
        let text: &Rope = document.text();
        let parts: Vec<String> = self
            .selections(cx)
            .iter()
            .filter(|selection| !selection.is_empty())
            .map(|selection| text.slice(selection.range()).into_owned())
            .collect();
        if parts.is_empty() {
            return None;
        }
        let plain = parts.join("\n");
        let syntax = SyntaxTree::parse(&plain, document.syntax().dialect());
        let html = render_html(&syntax, &plain, HtmlOptions::default());
        Some((plain, html))
    }

    fn clipboard_notice(&self, warning: Option<String>, cx: &mut Context<Self>) {
        if let Some(message) = warning {
            cx.emit(EditorEvent::Notice { message });
        }
    }

    pub(crate) fn copy(&mut self, cx: &mut Context<Self>) {
        if let Some((plain, html)) = self.selected_clipboard(cx) {
            let warning = crate::clipboard::write(cx, plain, Some(html));
            self.clipboard_notice(warning, cx);
        }
    }

    pub(crate) fn cut(&mut self, cx: &mut Context<Self>) {
        if self.marked_range(cx).is_some() {
            return;
        }
        if let Some((plain, html)) = self.selected_clipboard(cx)
            && self.run(&commands::backspace, cx)
        {
            let warning = crate::clipboard::write(cx, plain, Some(html));
            self.clipboard_notice(warning, cx);
        }
    }

    pub(crate) fn paste(&mut self, cx: &mut Context<Self>) {
        if self.marked_range(cx).is_some() {
            return;
        }
        let data = crate::clipboard::read(cx);
        if self.is_markdown(cx)
            && let Some(image) = data.image
        {
            self.paste_image(image.bytes, cx);
            return;
        }
        if self.projection(cx) == ProjectionPolicy::LiveWysiwyg
            && let Some(html) = data.html.as_deref()
        {
            let outcome = {
                let Some(document) = self.model.read(cx).document(self.doc) else {
                    return;
                };
                let Some(pane) = document.pane(self.pane) else {
                    return;
                };
                commands::paste_html(document, pane, html)
            };
            match outcome {
                Ok(Some(transaction)) => {
                    self.commit(&transaction, cx);
                    return;
                }
                Err(error) => {
                    self.fail(
                        format!("HTML paste failed; plain text was used: {error}"),
                        cx,
                    );
                    // Continue with the independent plain-text representation.
                }
                Ok(None) => {}
            }
        }
        let Some(text) = data.plain else {
            return;
        };
        self.run(&|session, pane| commands::paste(session, pane, &text), cx);
    }

    fn paste_image(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        self.spawn_asset_import(
            Box::new(move |store, document, _hooks| {
                let imported = store
                    .and_then(|store| {
                        store
                            .import_bytes(document, &bytes)
                            .map_err(|error| error.to_string())
                    })
                    .map(|asset| asset.markdown);
                match imported {
                    Ok(markdown) => ImportBatch::inserted(markdown),
                    Err(error) => ImportBatch::failed(format!("Cannot import image: {error}")),
                }
            }),
            cx,
        );
    }

    pub(crate) fn choose_media(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_markdown(cx) || self.marked_range(cx).is_some() {
            return;
        }
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(crate::i18n::tr("editor.insert_image_prompt")),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                window.focus(&this.focus_handle, cx);
                this.import_media_files(paths, cx);
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn fail(&self, message: String, cx: &mut Context<Self>) {
        cx.emit(EditorEvent::OperationFailed { message });
    }

    /// Replaces the pane's selection with `range` (when given), so the next
    /// command acts on it.
    pub(crate) fn select_range(
        &mut self,
        range: std::ops::Range<pica_buffer::BufferOffset>,
        cx: &mut Context<Self>,
    ) {
        let (doc, pane) = (self.doc, self.pane);
        let selection =
            pica_buffer::SelectionSet::single(pica_buffer::Selection::new(range.start, range.end));
        self.model.update(cx, |model, _| {
            model.update_pane(doc, pane, |state| state.set_selections(selection));
        });
    }

    /// Inserts text through the same user transaction path as typing. This is
    /// deliberately inert while an IME marked range is active.
    pub fn insert_text(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        if self.marked_range(cx).is_some() {
            return false;
        }
        self.type_text(text, None, cx)
    }

    /// Commits plain text typed at the carets (or over the selections).
    pub(crate) fn type_text(
        &mut self,
        text: &str,
        policy: Option<UndoPolicy>,
        cx: &mut Context<Self>,
    ) -> bool {
        let transaction = {
            let Some(document) = self.model.read(cx).document(self.doc) else {
                return false;
            };
            let Some(pane) = document.pane(self.pane) else {
                return false;
            };
            commands::insert_text(document, pane, text)
        };
        let Some(mut transaction) = transaction else {
            return false;
        };
        if let Some(policy) = policy {
            transaction.undo_policy = policy;
        }
        self.commit(&transaction, cx)
    }
}
