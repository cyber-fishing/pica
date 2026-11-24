//! Opening, activating, saving and closing documents, and asking before
//! unsaved work is lost.

use std::collections::hash_map::Entry;
use std::ops::Range;

use gpui::{Context, PathPromptOptions, PromptLevel, Window};
use pica_buffer::{BufferOffset, Selection, SelectionSet};
use pica_workspace::{DocumentId, WorkspaceError, WorkspacePath};

use super::{ShellError, WorkbenchView};
use crate::editor::EditorView;
use crate::sidebar::SidebarPanel;

/// The notice shown when a document could not be saved.
fn save_notice(error: &WorkspaceError) -> String {
    match error {
        WorkspaceError::DiskChanged { .. } => format!(
            "Not saved: {error}. The file on disk was left untouched and your edits are kept."
        ),
        _ => format!("Not saved: {error}. Your edits are kept."),
    }
}

type Continuation = Box<dyn FnOnce(&mut WorkbenchView, &mut Window, &mut Context<WorkbenchView>)>;

impl WorkbenchView {
    /// Shows `message` in the status area, or in the empty state when no
    /// folder is open.
    pub fn report(&mut self, message: impl Into<gpui::SharedString>, cx: &mut Context<Self>) {
        let message = message.into();
        match &self.open {
            Some(open) => open
                .status
                .update(cx, |status, cx| status.show_notice(message, cx)),
            None => {
                self.error = Some(message);
                cx.notify();
            }
        }
    }

    pub(crate) fn open_or_report(
        &mut self,
        path: &WorkspacePath,
        selection: Option<Range<BufferOffset>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(error) = self.open_file(path, selection, window, cx) {
            self.report(format!("Cannot open {path}: {error}"), cx);
        }
    }

    /// Opens the file at the workspace-relative `path` in a tab (activating
    /// the tab it already has) and optionally selects `selection` in it.
    ///
    /// # Errors
    ///
    /// Returns [`ShellError::NoWorkspace`], or the workspace or editor error
    /// when the file cannot be opened.
    pub fn open_file(
        &mut self,
        path: &WorkspacePath,
        selection: Option<Range<BufferOffset>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<DocumentId, ShellError> {
        let open = self.open.as_mut().ok_or(ShellError::NoWorkspace)?;
        let model = open.model.clone();
        let doc = model.update(cx, |model, _| model.session_mut().open_document(path))?;
        if let Entry::Vacant(slot) = open.editors.entry(doc) {
            slot.insert(EditorView::open(&model, doc, window, cx)?);
        }
        self.activate(doc, window, cx);
        if let Some(range) = selection {
            self.select_in_active(range, window, cx);
        }
        Ok(doc)
    }

    /// Opens the file at `relative`, a path inside the workspace.
    ///
    /// # Errors
    ///
    /// As [`WorkbenchView::open_file`], plus a rejected path.
    pub fn open_file_named(
        &mut self,
        relative: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<DocumentId, ShellError> {
        let open = self.open.as_ref().ok_or(ShellError::NoWorkspace)?;
        let path = open.model.read(cx).session().resolve(relative)?;
        self.open_file(&path, None, window, cx)
    }

    /// Makes `doc` the active tab and points the panels at it.
    pub fn activate(&mut self, doc: DocumentId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        if !open.editors.contains_key(&doc) {
            return;
        }
        open.tabs.open(doc);
        self.retarget(window, cx);
    }

    /// Points the panels, the find bar and the status bar at the active tab
    /// and focuses its editor.
    fn retarget(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_ref() else {
            return;
        };
        let active = open.tabs.active();
        let editor = active.and_then(|doc| open.editors.get(&doc)).cloned();
        open.files
            .update(cx, |files, cx| files.set_active(active, cx));
        open.outline
            .update(cx, |outline, cx| outline.set_document(active, cx));
        open.find
            .update(cx, |find, cx| find.set_target(editor.clone(), cx));
        open.status
            .update(cx, |status, cx| status.set_target(editor.clone(), cx));
        if let Some(editor) = editor {
            window.focus(&editor.read(cx).focus().clone());
        }
        cx.notify();
    }

    /// Selects `range` in the active editor and focuses it.
    pub(crate) fn select_in_active(
        &mut self,
        range: Range<BufferOffset>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.active_editor().cloned() else {
            return;
        };
        let selection = SelectionSet::single(Selection::new(range.start, range.end));
        editor.update(cx, |editor, cx| editor.set_selections(selection, cx));
        window.focus(&editor.read(cx).focus().clone());
    }

    /// Activates the next tab, wrapping around.
    pub fn next_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .open
            .as_mut()
            .and_then(|open| open.tabs.activate_next())
            .is_some()
        {
            self.retarget(window, cx);
        }
    }

    /// Activates the previous tab, wrapping around.
    pub fn previous_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .open
            .as_mut()
            .and_then(|open| open.tabs.activate_previous())
            .is_some()
        {
            self.retarget(window, cx);
        }
    }

    /// Shows a sidebar panel; the Search panel also takes keyboard focus.
    pub fn show_panel(&mut self, panel: SidebarPanel, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        open.panel = panel;
        if panel == SidebarPanel::Search {
            let search = open.search.clone();
            search.update(cx, |search, cx| search.focus(window, cx));
        }
        cx.notify();
    }

    /// Shows the find bar for the active editor and focuses its query field.
    pub fn show_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        if open.tabs.active().is_none() {
            return;
        }
        open.find_visible = true;
        let find = open.find.clone();
        find.update(cx, |find, cx| find.focus(window, cx));
        cx.notify();
    }

    /// Hides the find bar and gives the focus back to the editor.
    pub fn hide_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(open) = self.open.as_mut() {
            open.find_visible = false;
        }
        if let Some(editor) = self.active_editor() {
            window.focus(&editor.read(cx).focus().clone());
        }
        cx.notify();
    }

    /// Switches the active editor between Live and Source.
    pub fn toggle_projection(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = self.open.as_ref() {
            open.status
                .update(cx, |status, cx| status.toggle_projection(cx));
        }
    }

    /// Saves one document. On failure the reason goes to the notice area; the
    /// buffer and the file on disk are left as they were.
    pub fn save(&mut self, doc: DocumentId, cx: &mut Context<Self>) -> bool {
        let Some(open) = self.open.as_ref() else {
            return false;
        };
        let result = open.model.update(cx, |model, cx| {
            let result = model.session_mut().save_document(doc);
            cx.notify();
            result
        });
        match result {
            Ok(()) => {
                open.status.update(cx, |status, cx| status.clear_notice(cx));
                true
            }
            Err(error) => {
                self.report(save_notice(&error), cx);
                false
            }
        }
    }

    /// Saves the active document.
    pub fn save_active(&mut self, cx: &mut Context<Self>) {
        if let Some(doc) = self.active_document() {
            self.save(doc, cx);
        }
    }

    /// The open documents with unsaved edits and their file names.
    fn dirty_documents(&self, cx: &gpui::App) -> Vec<(DocumentId, String)> {
        let Some(open) = self.open.as_ref() else {
            return Vec::new();
        };
        let model = open.model.read(cx);
        open.tabs
            .tabs()
            .iter()
            .filter(|&&doc| model.document(doc).is_some_and(|d| d.is_dirty()))
            .filter_map(|&doc| {
                let name = model.session().document_path(doc)?.file_name().to_owned();
                Some((doc, name))
            })
            .collect()
    }

    /// Saves every document with unsaved edits; `false` if any failed.
    fn save_all(&mut self, cx: &mut Context<Self>) -> bool {
        let dirty = self.dirty_documents(cx);
        dirty
            .into_iter()
            .fold(true, |all, (doc, _)| self.save(doc, cx) && all)
    }

    /// Closes a tab, asking first when it has unsaved edits.
    pub fn close_tab(&mut self, doc: DocumentId, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, name)) = self
            .dirty_documents(cx)
            .into_iter()
            .find(|(id, _)| *id == doc)
        else {
            self.close_tab_now(doc, window, cx);
            return;
        };
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Save changes to {name}?"),
            Some("Your changes will be lost if you do not save them."),
            &["Save", "Don't Save", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let Ok(choice) = answer.await else { return };
            this.update_in(cx, |this, window, cx| match choice {
                0 if this.save(doc, cx) => this.close_tab_now(doc, window, cx),
                1 => this.close_tab_now(doc, window, cx),
                _ => {}
            })
            .ok();
        })
        .detach();
    }

    /// Closes the active tab, asking first when it has unsaved edits.
    pub fn close_active_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(doc) = self.active_document() {
            self.close_tab(doc, window, cx);
        }
    }

    /// Closes a tab and its document, discarding unsaved edits.
    pub fn close_tab_now(&mut self, doc: DocumentId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        if !open.tabs.contains(doc) {
            return;
        }
        open.tabs.close(doc);
        self.retarget(window, cx);
        if let Some(open) = self.open.as_mut() {
            open.editors.remove(&doc);
            let model = open.model.clone();
            model.update(cx, |model, cx| {
                model.session_mut().close_document(doc);
                cx.notify();
            });
        }
        cx.notify();
    }

    /// Runs `then` once no document has unsaved edits: immediately when none
    /// has, otherwise after the user chose to save or discard them. Cancelling
    /// the question drops `then`.
    pub(crate) fn guard_dirty(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: Continuation,
    ) {
        let dirty = self.dirty_documents(cx);
        if dirty.is_empty() {
            then(self, window, cx);
            return;
        }
        let names: Vec<String> = dirty.into_iter().map(|(_, name)| name).collect();
        let answer = window.prompt(
            PromptLevel::Warning,
            "You have unsaved changes",
            Some(&names.join(", ")),
            &["Save All", "Discard", "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let Ok(choice) = answer.await else { return };
            this.update_in(cx, |this, window, cx| match choice {
                0 if this.save_all(cx) => then(this, window, cx),
                1 => then(this, window, cx),
                _ => {}
            })
            .ok();
        })
        .detach();
    }

    /// The window's close button: lets the window close when nothing is
    /// unsaved, otherwise asks and closes it later.
    pub(crate) fn confirm_window_close(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.closing || self.dirty_documents(cx).is_empty() {
            return true;
        }
        self.guard_dirty(
            window,
            cx,
            Box::new(|this, window, _| {
                this.closing = true;
                window.remove_window();
            }),
        );
        false
    }

    /// Quits the application after asking about unsaved documents.
    pub fn quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.guard_dirty(window, cx, Box::new(|_, _, cx| cx.quit()));
    }

    /// Asks for a folder and opens it, after asking about unsaved documents.
    pub fn choose_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open Folder".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(root) = paths.into_iter().next() else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                this.guard_dirty(
                    window,
                    cx,
                    Box::new(move |this, window, cx| {
                        if let Err(error) = this.open_folder(&root, window, cx) {
                            this.report(format!("Cannot open the folder: {error}"), cx);
                        }
                    }),
                );
            })
            .ok();
        })
        .detach();
    }
}
