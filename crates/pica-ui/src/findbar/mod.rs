//! The in-document find and replace bar shown above the editor (cmd-f).
//!
//! Matching and replacing are `pica_editor::FindState`'s; this view only
//! drives it and shows the active match by selecting it.

mod render;
mod search;
pub(crate) mod shared;

pub use search::DEBOUNCE;

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use gpui::{
    AppContext, Context, Entity, EventEmitter, KeyBinding, SharedString, Subscription, Task, Window,
};
use pica_buffer::{Revision, Rope, Selection, SelectionSet, Timestamp, Transaction};
use pica_editor::{FindOptions, FindState, PaneId};
use pica_workspace::DocumentId;
use search::Followup;

use crate::components::{TextInput, TextInputEvent};
use crate::editor::EditorView;
use crate::i18n::{self, Locale};
use crate::model::WorkspaceModel;

const KEY_CONTEXT: &str = "PicaFind";
gpui::actions!(
    pica_find,
    [
        /// Dismisses Find when one of its controls has keyboard focus.
        CloseFind,
    ]
);

pub(crate) fn bindings() -> [KeyBinding; 1] {
    [KeyBinding::new("escape", CloseFind, Some(KEY_CONTEXT))]
}

/// What the find bar announces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FindBarEvent {
    /// The user pressed escape or the close button.
    Close,
}

struct Target {
    doc: DocumentId,
    pane: PaneId,
    editor: Entity<EditorView>,
}

/// The find bar view; it works on one editor at a time.
pub struct FindBar {
    model: Entity<WorkspaceModel>,
    target: Option<Target>,
    query: Entity<TextInput>,
    replacement: Entity<TextInput>,
    options: FindOptions,
    error: Option<SharedString>,
    /// Bumped by every search request; only the newest may publish.
    generation: u64,
    debounce: Option<Task<()>>,
    scan: bool,
    /// Tells the running scan to stop; replaced with each scan.
    cancel: Arc<AtomicBool>,
    searching: bool,
    /// What to do once the matches are current again.
    followup: Option<Followup>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<FindBarEvent> for FindBar {}

impl Drop for FindBar {
    fn drop(&mut self) {
        self.abandon();
    }
}

impl FindBar {
    /// Creates a bar with an empty query and no target.
    pub fn new(model: Entity<WorkspaceModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder(i18n::tr("find.placeholder_find"), window, cx)
                .aria_label(i18n::tr("find.placeholder_find"))
        });
        let replacement = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder(i18n::tr("find.placeholder_replace"), window, cx)
                .aria_label(i18n::tr("find.placeholder_replace"))
        });
        let on_query = cx.subscribe_in(
            &query,
            window,
            |this, _, event: &TextInputEvent, window, cx| match event {
                TextInputEvent::Changed => this.schedule(window, cx),
                TextInputEvent::Submitted { reverse: false } => this.next(cx),
                TextInputEvent::Submitted { reverse: true } => this.previous(cx),
                TextInputEvent::Cancelled => this.close(cx),
            },
        );
        let on_replace =
            cx.subscribe(
                &replacement,
                |this, _, event: &TextInputEvent, cx| match event {
                    TextInputEvent::Submitted { .. } => this.replace(cx),
                    TextInputEvent::Cancelled => this.close(cx),
                    TextInputEvent::Changed => {}
                },
            );
        let on_locale = cx.observe_global_in::<Locale>(window, |this, window, cx| {
            this.refresh_translations(window, cx);
        });
        Self {
            model,
            target: None,
            query,
            replacement,
            options: FindOptions::default(),
            error: None,
            generation: 0,
            debounce: None,
            scan: false,
            cancel: Arc::default(),
            searching: false,
            followup: None,
            _subscriptions: vec![on_query, on_replace, on_locale],
        }
    }

    /// Re-resolves the placeholders after a language change; the fields keep
    /// their text and caret.
    fn refresh_translations(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = i18n::tr("find.placeholder_find");
        self.query.update(cx, |field, cx| {
            field.set_placeholder(query.clone(), window, cx);
            field.set_aria_label(query, cx);
        });
        let replace = i18n::tr("find.placeholder_replace");
        self.replacement.update(cx, |field, cx| {
            field.set_placeholder(replace.clone(), window, cx);
            field.set_aria_label(replace, cx);
        });
    }

    /// The query field.
    #[must_use]
    pub fn query_field(&self) -> &Entity<TextInput> {
        &self.query
    }

    /// The replacement field.
    #[must_use]
    pub fn replacement_field(&self) -> &Entity<TextInput> {
        &self.replacement
    }

    /// The matching options.
    #[must_use]
    pub fn options(&self) -> FindOptions {
        self.options
    }

    /// Points the bar at `editor` (or at nothing) and searches its document
    /// again with the current query.
    pub fn set_target(&mut self, editor: Option<Entity<EditorView>>, cx: &mut Context<Self>) {
        self.target = editor.map(|editor| {
            let view = editor.read(cx);
            Target {
                doc: view.document_id(),
                pane: view.pane_id(),
                editor,
            }
        });
        self.run(None, cx);
    }

    /// Focuses the query field with its text selected.
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.query.update(cx, |field, cx| {
            field.focus(window, cx);
            field.select_all(cx);
        });
    }

    /// The match count and the 1-based active index of the target document.
    #[must_use]
    pub fn counts(&self, cx: &gpui::App) -> (usize, Option<usize>) {
        self.target
            .as_ref()
            .and_then(|target| {
                let document = self.model.read(cx).document(target.doc)?;
                let find = document.pane(target.pane)?.find();
                Some((find.matches().len(), find.active().map(|index| index + 1)))
            })
            .unwrap_or((0, None))
    }

    /// Runs `f` on the target pane's find state with the document text and
    /// revision.
    fn with_find<R>(
        &self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut FindState, &Rope, Revision) -> R,
    ) -> Option<R> {
        let target = self.target.as_ref()?;
        let (doc, pane) = (target.doc, target.pane);
        self.model
            .update(cx, |model, _| {
                model.configure_document(doc, |document| {
                    let text = document.text().clone();
                    let revision = document.revision();
                    let state = document.pane_mut(pane)?.find_mut();
                    Some(f(state, &text, revision))
                })
            })
            .flatten()
    }

    /// Activates the next match after the caret and selects it.
    pub fn next(&mut self, cx: &mut Context<Self>) {
        self.select(true, cx);
    }

    /// Activates the previous match before the caret and selects it.
    pub fn previous(&mut self, cx: &mut Context<Self>) {
        if !self.require_current(Followup::Previous, cx) {
            return;
        }
        let Some(caret) = self.caret(cx) else { return };
        let range = self
            .with_find(cx, |find, _, _| find.select_previous(caret.start()))
            .flatten();
        self.show(range, cx);
    }

    fn caret(&self, cx: &mut Context<Self>) -> Option<Selection> {
        let target = self.target.as_ref()?;
        Some(target.editor.read(cx).selections(cx).primary())
    }

    /// Selects the match after the caret. `past_selection` starts the search
    /// at the end of the current selection (so repeating moves on) instead of
    /// at its start (so typing keeps the match under the caret).
    fn select(&mut self, past_selection: bool, cx: &mut Context<Self>) {
        if !self.require_current(Followup::Select { past_selection }, cx) {
            return;
        }
        let Some(caret) = self.caret(cx) else { return };
        let from = if past_selection {
            caret.end()
        } else {
            caret.start()
        };
        let range = self
            .with_find(cx, |find, _, _| find.select_next(from))
            .flatten();
        self.show(range, cx);
    }

    fn show(
        &mut self,
        range: Option<std::ops::Range<pica_buffer::BufferOffset>>,
        cx: &mut Context<Self>,
    ) {
        if let (Some(range), Some(target)) = (range, self.target.as_ref()) {
            let selection = SelectionSet::single(Selection::new(range.start, range.end));
            target.editor.update(cx, |editor, cx| {
                editor.set_selections(selection, cx);
                editor.reveal(range.start, cx);
            });
        }
        cx.notify();
    }

    /// Replaces the active match (selecting the first one if none is active
    /// yet), then moves on to the next. Waits for matches that are current
    /// for the document, so a stale one is never written.
    pub fn replace(&mut self, cx: &mut Context<Self>) {
        if !self.require_current(Followup::Replace, cx) {
            return;
        }
        let replacement = self.replacement.read(cx).value(cx).to_string();
        if self.counts(cx).1.is_none() {
            self.select(false, cx);
            return;
        }
        let transaction = self
            .with_find(cx, |find, text, _| find.replace_active(text, &replacement))
            .flatten();
        if self.commit(transaction, cx) {
            self.run(
                Some(Followup::Select {
                    past_selection: true,
                }),
                cx,
            );
        }
    }

    /// Replaces every match in one undo step. Waits for matches that are
    /// current for the document, so a stale one is never written.
    pub fn replace_all(&mut self, cx: &mut Context<Self>) {
        if !self.require_current(Followup::ReplaceAll, cx) {
            return;
        }
        let replacement = self.replacement.read(cx).value(cx).to_string();
        let transaction = self
            .with_find(cx, |find, text, _| find.replace_all(text, &replacement))
            .flatten();
        if self.commit(transaction, cx) {
            self.run(None, cx);
        }
    }

    fn commit(&mut self, transaction: Option<Transaction>, cx: &mut Context<Self>) -> bool {
        let (Some(transaction), Some(target)) = (transaction, self.target.as_ref()) else {
            return false;
        };
        let (doc, pane) = (target.doc, target.pane);
        let at = now();
        self.model
            .update(cx, |model, cx| {
                model.update_document(doc, cx, |document| {
                    document.commit(Some(pane), &transaction, None, at).is_ok()
                })
            })
            .unwrap_or(false)
    }

    /// Asks the shell to hide the bar; a scan in flight is abandoned.
    fn close(&mut self, cx: &mut Context<Self>) {
        self.abandon();
        self.followup = None;
        cx.notify();
        cx.emit(FindBarEvent::Close);
    }

    fn flip(&mut self, edit: impl FnOnce(&mut FindOptions), cx: &mut Context<Self>) {
        edit(&mut self.options);
        self.run(
            Some(Followup::Select {
                past_selection: false,
            }),
            cx,
        );
    }
}

/// The wall clock as an undo-history timestamp; the history never reads a
/// clock itself.
pub(crate) fn now() -> Timestamp {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        });
    Timestamp::from_millis(millis)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui::{TestAppContext, px, size};
    use pica_workspace::{WorkspaceConfig, WorkspaceSession};

    use super::*;
    use crate::{Theme, components};

    #[gpui::test]
    fn closing_find_by_key_waits_until_composition_ends(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().expect("workspace folder");
        let workspace = WorkspaceSession::open(directory.path(), WorkspaceConfig::default())
            .expect("workspace");
        let model = cx.new(|_| {
            WorkspaceModel::with_server(pica_mcp::McpServer::new(
                workspace,
                pica_mcp::ServerConfig::default(),
            ))
        });
        cx.update(|cx| {
            Theme::light().install(cx);
            components::init(cx);
            crate::keymap::install(cx);
        });
        let (bar, cx) = cx.add_window_view(move |window, cx| FindBar::new(model, window, cx));
        cx.simulate_resize(size(px(520.0), px(160.0)));
        let closed = Rc::new(Cell::new(false));
        let seen = closed.clone();
        cx.update(|window, cx| {
            cx.subscribe(&bar, move |_, _: &FindBarEvent, _| seen.set(true))
                .detach();
            window.activate_window();
        });
        bar.update_in(cx, |bar, window, cx| bar.focus(window, cx));
        cx.run_until_parked();
        let field = bar.read_with(cx, |bar, _| bar.query.clone());
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
            let mut input = components::test_input(field.read(cx), window);
            input.compose_text(None, "文", Some(1..1), cx);
        });
        cx.simulate_keystrokes("escape");
        assert!(!closed.get());
        cx.simulate_keystrokes("escape");
        assert!(closed.get());
    }
}
