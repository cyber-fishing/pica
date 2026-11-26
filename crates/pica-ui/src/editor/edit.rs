//! Editing: commands, undo and redo, and the clipboard. Every edit goes
//! through a `pica_editor::commands` function and the session's commit; when
//! a command returns `None` nothing happens (no fallback edit).

use std::path::PathBuf;

use gpui::{Context, PathPromptOptions, Window};
use pica_buffer::{Revision, Rope, SelectionSet, TextSource, Timestamp, Transaction, UndoPolicy};
use pica_editor::commands::{self, InlineFormat};
use pica_editor::{
    DocumentSession, PaneState, ProjectionPolicy, SessionError, TableMove, TableNavPolicy,
    TableNavigation, TableOp,
};
use pica_markdown::{HtmlOptions, SyntaxTree, render_html};

use super::{EditorEvent, EditorView};
use crate::settings::SettingsManager;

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

    fn commit_inner(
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

    /// Applies one CST-backed structural table operation at the primary caret.
    /// The transaction is committed once and remains one Undo step.
    pub fn apply_table_op(
        &mut self,
        operation: TableOp,
        cx: &mut Context<Self>,
    ) -> Result<bool, pica_editor::TableError> {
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
        self.run(&commands::enter, cx);
    }

    /// Tab: indents list items; anywhere else it types a tab.
    pub(crate) fn indent(&mut self, cx: &mut Context<Self>) {
        if self.marked_range(cx).is_some() {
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
        self.run(
            &|session, pane| commands::toggle_inline(session, pane, format),
            cx,
        );
    }

    pub(crate) fn set_heading(&mut self, level: u8, cx: &mut Context<Self>) {
        self.run(
            &|session, pane| commands::set_heading_level(session, pane, level),
            cx,
        );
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
        if let Some(image) = data.image {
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
            move |store, document| {
                store
                    .import_bytes(document, &bytes)
                    .map(|asset| asset.markdown)
            },
            cx,
        );
    }

    /// Imports image files chosen in a picker or dropped onto the editor. All
    /// files are validated and stored off the UI thread, then their references
    /// are inserted by one revision-pinned transaction and one Undo step.
    pub fn import_image_files(&mut self, sources: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.import_files(sources, Vec::new(), cx);
    }

    /// Like [`Self::import_image_files`], inserting the ready-made Markdown
    /// `links` of other dropped files in the same transaction.
    pub(super) fn import_files(
        &mut self,
        sources: Vec<PathBuf>,
        links: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        if (sources.is_empty() && links.is_empty()) || self.marked_range(cx).is_some() {
            return;
        }
        self.spawn_asset_import(
            move |store, document| {
                let mut markdown = links;
                for source in sources {
                    markdown.push(store.import_file(document, &source)?.markdown);
                }
                Ok(markdown.join("\n\n"))
            },
            cx,
        );
    }

    pub(crate) fn choose_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.marked_range(cx).is_some() {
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
                this.import_image_files(paths, cx);
            })
            .ok();
        })
        .detach();
    }

    fn spawn_asset_import(
        &mut self,
        work: impl FnOnce(
            &pica_workspace::AssetStore,
            &pica_workspace::WorkspacePath,
        ) -> Result<String, pica_workspace::AssetError>
        + Send
        + 'static,
        cx: &mut Context<Self>,
    ) {
        let selections = self.selections(cx);
        let directory = SettingsManager::global(cx).map_or_else(
            || "assets".to_owned(),
            |manager| manager.read(cx).settings().files.asset_directory.clone(),
        );
        let prepared = {
            let model = self.model.read(cx);
            let Some(document) = model.document(self.doc) else {
                return;
            };
            let Some(path) = model.session().document_path(self.doc).cloned() else {
                return;
            };
            let revision = document.revision();
            match model.session().asset_store(&directory) {
                Ok(store) => Some((store, path, revision)),
                Err(error) => {
                    self.fail(format!("Cannot import image: {error}"), cx);
                    None
                }
            }
        };
        let Some((store, path, revision)) = prepared else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { work(&store, &path) })
                .await;
            this.update(cx, |this, cx| {
                this.finish_image_paste(result, revision, selections, cx);
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn finish_image_paste(
        &mut self,
        result: Result<String, pica_workspace::AssetError>,
        revision: Revision,
        selections: SelectionSet,
        cx: &mut Context<Self>,
    ) {
        let markdown = match result {
            Ok(markdown) => markdown,
            Err(error) => {
                self.fail(format!("Cannot import image: {error}"), cx);
                return;
            }
        };
        let transaction = {
            let Some(document) = self.model.read(cx).document(self.doc) else {
                return;
            };
            if document.revision() != revision {
                self.fail(
                    "The image was saved, but the document changed before it could be inserted. Try again.".to_owned(),
                    cx,
                );
                return;
            }
            let Some(pane) = document.pane(self.pane) else {
                return;
            };
            commands::paste_at(document, pane, &selections, &markdown)
        };
        let Some(transaction) = transaction else {
            self.fail(
                "The image could not be inserted at the captured selection.".to_owned(),
                cx,
            );
            return;
        };
        if let Err(error) = self.commit_inner(&transaction, Some(revision), cx) {
            self.fail(format!("Image insertion failed: {error}"), cx);
        }
    }

    fn fail(&self, message: String, cx: &mut Context<Self>) {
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
