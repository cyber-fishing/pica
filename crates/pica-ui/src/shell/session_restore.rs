//! Remembering and restoring the editing session of a workspace: its panes,
//! tabs, active tabs and each view's caret, scroll and zoom.
//!
//! The session is saved when the window is asked to close, when the
//! application quits, before another workspace replaces this one, and a
//! moment after the tabs change, so a crash loses little. It is restored
//! whenever a workspace opens. Restoring is best effort: a file that is gone
//! is skipped, positions are clamped to the file as it is now, and nothing a
//! restore does marks a document dirty or fails the open.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use gpui::{Context, Window};
use pica_buffer::BufferOffset;
use pica_settings::{
    MarkdownViewMode, PaneSession, ResourcePosition, SessionState, TabSession, TextPosition,
    ViewPosition as Saved, session_path,
};
use pica_workspace::WorkspacePath;

use super::session_cap::{MAX_RESTORED_TABS, tabs_to_restore};
use super::split::MAX_PANES;
use super::split_zones::Side;
use super::{PaneTab, ShellError, WorkbenchView};
use crate::editor::{ViewPosition, markdown_projection};

/// How long the tabs stay unchanged before the session is written out.
const SAVE_DEBOUNCE: Duration = Duration::from_millis(1500);

/// Where sessions are kept, the debounce state of the pending write and the
/// ordering of writes that may run on different threads.
#[derive(Default)]
pub(crate) struct SessionPersistence {
    dir: Option<PathBuf>,
    generation: u64,
    /// Same-root auxiliary views never write the owner's per-root session.
    pub(super) suspended: bool,
    /// Set while a restore opens tabs: nothing is saved until it is done.
    pub(super) restoring: bool,
    /// Hands out a ticket to every write, in the order they were requested.
    tickets: Arc<AtomicU64>,
    /// The ticket of the last write that ran; an older one is dropped, so a
    /// slow background write never replaces a newer snapshot.
    written: Arc<Mutex<u64>>,
}

/// A snapshot waiting to be written, on whichever thread runs it.
type SessionWrite = Box<dyn FnOnce() + Send>;

/// A saved active tab is either ready now or awaiting content classification.
#[derive(Clone, Copy)]
enum RestoredTab {
    Ready(PaneTab),
    Resource,
}

fn offset_to_saved(offset: BufferOffset) -> u64 {
    u64::try_from(offset.get()).unwrap_or(u64::MAX)
}

fn offset_from_saved(offset: u64) -> BufferOffset {
    BufferOffset::new(usize::try_from(offset).unwrap_or(usize::MAX))
}

fn text_to_saved(position: ViewPosition, markdown_view: Option<MarkdownViewMode>) -> Saved {
    Saved::Text(TextPosition {
        anchor: offset_to_saved(position.anchor),
        head: offset_to_saved(position.head),
        scroll_offset: offset_to_saved(position.scroll_offset),
        scroll_y: position.scroll_y,
        markdown_view,
    })
}

fn text_from_saved(position: TextPosition) -> ViewPosition {
    ViewPosition {
        anchor: offset_from_saved(position.anchor),
        head: offset_from_saved(position.head),
        scroll_offset: offset_from_saved(position.scroll_offset),
        scroll_y: position.scroll_y,
    }
}

impl WorkbenchView {
    /// Keeps and restores each workspace's session under `dir`.
    pub fn enable_session_restore(&mut self, dir: PathBuf) {
        self.session.dir = Some(dir);
    }

    fn session_file(&self, cx: &Context<Self>) -> Option<PathBuf> {
        let dir = self.session.dir.as_deref()?;
        let root = self.open.as_ref()?.model.read(cx).session().root();
        Some(session_path(dir, root))
    }

    /// A write of the session of the open workspace as it is now, to run on
    /// any thread. A failure only costs the next launch its memory of the
    /// tabs, so it goes to stderr.
    fn session_write(&self, cx: &Context<Self>) -> Option<SessionWrite> {
        if self.session.suspended {
            return None;
        }
        let file = self.session_file(cx)?;
        let state = self.snapshot_session(cx);
        let ticket = self.session.tickets.fetch_add(1, Ordering::Relaxed) + 1;
        let written = Arc::clone(&self.session.written);
        Some(Box::new(move || {
            let mut last = written.lock().unwrap_or_else(PoisonError::into_inner);
            if *last > ticket {
                return;
            }
            *last = ticket;
            if let Err(error) = state.save(&file) {
                eprintln!("pica: cannot save the workspace session: {error}");
            }
        }))
    }

    /// Writes the session of the open workspace now, before returning: for
    /// closing, quitting and replacing the workspace.
    pub fn save_session(&self, cx: &Context<Self>) {
        if let Some(write) = self.session_write(cx) {
            write();
        }
    }

    /// Writes the session once the tabs have been quiet for a moment. The
    /// snapshot is taken on the UI thread; the file work is not.
    pub(super) fn schedule_session_save(&mut self, cx: &mut Context<Self>) {
        if self.session.dir.is_none() || self.session.suspended || self.session.restoring {
            return;
        }
        self.session.generation = self.session.generation.wrapping_add(1);
        let generation = self.session.generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DEBOUNCE).await;
            let write = this
                .update(cx, |this, cx| {
                    (this.session.generation == generation)
                        .then(|| this.session_write(cx))
                        .flatten()
                })
                .ok()
                .flatten();
            if let Some(write) = write {
                cx.background_executor().spawn(async move { write() }).await;
            }
        })
        .detach();
    }

    fn snapshot_session(&self, cx: &Context<Self>) -> SessionState {
        let Some(open) = self.open.as_ref() else {
            return SessionState::default();
        };
        let model = open.model.read(cx);
        let mut panes = Vec::new();
        let mut active_pane = 0;
        for (index, pane) in open.panes.iter().enumerate() {
            let mut tabs = Vec::new();
            let mut active = None;
            for &tab in pane.all_tabs.tabs() {
                if pane.preview_tab == Some(tab) {
                    continue;
                }
                let saved = match tab {
                    PaneTab::Document(doc) => {
                        let path = model.session().document_path(doc);
                        let editor = pane.editors.get(&doc);
                        path.zip(editor).map(|(path, editor)| TabSession {
                            path: path.to_string(),
                            view: text_to_saved(
                                editor.read(cx).view_position(cx),
                                path.is_markdown()
                                    .then(|| match editor.read(cx).projection(cx) {
                                        pica_editor::ProjectionPolicy::LiveWysiwyg => {
                                            MarkdownViewMode::Live
                                        }
                                        pica_editor::ProjectionPolicy::RawSource => {
                                            MarkdownViewMode::Source
                                        }
                                    }),
                            ),
                        })
                    }
                    PaneTab::Pdf(id) => pane.pdfs.get(&id).map(|pdf| {
                        let pdf = pdf.read(cx);
                        TabSession {
                            path: pdf.path().to_string(),
                            view: Saved::Pdf(pdf.view_position()),
                        }
                    }),
                    PaneTab::Resource(id) => pane.resources.get(&id).map(|resource| {
                        let resource = resource.read(cx);
                        let position_ms = resource.position().map(|position| {
                            u64::try_from(position.as_millis()).unwrap_or(u64::MAX)
                        });
                        TabSession {
                            path: resource.path().to_string(),
                            view: Saved::Resource(ResourcePosition::new(position_ms)),
                        }
                    }),
                    // Window-level pages are intentionally not restored as
                    // documents; their live state is cheap to reopen on demand.
                    PaneTab::Settings | PaneTab::Review | PaneTab::Folders | PaneTab::Problems => {
                        None
                    }
                };
                if let Some(saved) = saved {
                    if pane.all_tabs.active() == Some(tab) {
                        active = Some(tabs.len());
                    }
                    tabs.push(saved);
                }
            }
            if tabs.is_empty() {
                continue;
            }
            if index == open.active_pane {
                active_pane = panes.len();
            }
            panes.push(PaneSession { tabs, active });
        }
        let mut state = SessionState::new(panes, active_pane);
        state.show_gitignored = open.files.read(cx).show_gitignored();
        state
    }

    /// Reopens the tabs saved for the workspace that was just opened. Tabs
    /// open without being activated; each pane's saved active tab is
    /// activated once at the end and the panels refresh once.
    pub(super) fn restore_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(file) = self.session_file(cx) else {
            return;
        };
        let state = SessionState::load(&file);
        if let Some(open) = self.open.as_ref() {
            open.files.update(cx, |files, cx| {
                files.restore_gitignore_visibility(state.show_gitignored, cx);
            });
        }
        if state.panes.is_empty() {
            return;
        }
        self.session.restoring = true;
        let placed = self.restore_panes(&state, window, cx);
        self.finish_restore(&placed, state.active_pane, window, cx);
        self.session.restoring = self.has_pending_resource_restore();
    }

    /// Opens the saved panes and tabs, at most [`MAX_RESTORED_TABS`] in all,
    /// and returns each pane's identity and the tab to activate in it.
    fn restore_panes(
        &mut self,
        state: &SessionState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<(u64, Option<RestoredTab>)> {
        let saved: Vec<_> = state.panes.iter().take(MAX_PANES).collect();
        let active_saved = state.active_pane.min(saved.len().saturating_sub(1));
        let shape: Vec<_> = saved
            .iter()
            .map(|pane| (pane.tabs.len(), pane.active))
            .collect();
        let kept = tabs_to_restore(&shape, MAX_RESTORED_TABS);
        let mut placed: Vec<(u64, Option<RestoredTab>)> = Vec::new();
        for (position, (pane, kept)) in saved.iter().zip(&kept).enumerate() {
            let index = if position == 0 {
                0
            } else {
                let Some(last) = placed.last().and_then(|(id, _)| self.pane_index(*id)) else {
                    break;
                };
                let Some(index) = self.insert_pane(last, Side::Right, cx) else {
                    break;
                };
                index
            };
            let Some(id) = self.open.as_ref().map(|open| open.panes[index].id) else {
                break;
            };
            let mut active = None;
            for &tab_index in kept {
                let is_active = pane.active == Some(tab_index);
                let restored = self.restore_tab(
                    index,
                    &pane.tabs[tab_index],
                    is_active,
                    is_active && position == active_saved,
                    window,
                    cx,
                );
                if is_active {
                    active = restored;
                }
            }
            placed.push((id, active));
        }
        placed
    }

    fn pane_index(&self, id: u64) -> Option<usize> {
        self.open.as_ref()?.pane_index(id)
    }

    /// Drops the panes nothing could be restored into, makes each pane's
    /// saved tab and the saved pane active, and refreshes the panels once.
    fn finish_restore(
        &mut self,
        placed: &[(u64, Option<RestoredTab>)],
        active_pane: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for (id, _) in placed {
            if let Some(index) = self.pane_index(*id)
                && !self.has_pending_resource_open(*id)
                && self
                    .open
                    .as_ref()
                    .is_some_and(|open| open.panes[index].all_tabs.is_empty())
            {
                self.discard_pane(index, cx);
            }
        }
        let active_id = placed
            .get(active_pane.min(placed.len().saturating_sub(1)))
            .map(|(id, _)| *id);
        let Some(open) = self.open.as_mut() else {
            return;
        };
        for (id, tab) in placed {
            let Some(index) = open.pane_index(*id) else {
                continue;
            };
            if let Some(RestoredTab::Ready(tab)) = tab {
                open.panes[index].all_tabs.activate(*tab);
                open.panes[index].sync_markdown_active();
            }
            if Some(*id) == active_id {
                open.active_pane = index;
            }
        }
        self.retarget(window, cx);
    }

    /// Opens one saved tab at the end of `pane`. Text and PDF positions apply
    /// immediately; a resource is reclassified asynchronously and its saved
    /// active/pane flags are carried by the request.
    fn restore_tab(
        &mut self,
        pane: usize,
        tab: &TabSession,
        activate: bool,
        activate_pane: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<RestoredTab> {
        let path = self.restorable_path(&tab.path, cx)?;
        if let Saved::Resource(position) = tab.view {
            self.restore_resource_in_pane(
                pane,
                &path,
                activate,
                activate_pane,
                position.position_ms().map(Duration::from_millis),
                window,
                cx,
            )
            .ok()?;
            return Some(RestoredTab::Resource);
        }
        let opened = self.open_tab_quietly(pane, &path, window, cx).ok()?;
        let target = self.open.as_ref()?.panes.get(pane)?;
        match (opened, tab.view) {
            (PaneTab::Document(doc), Saved::Text(position)) => {
                let editor = target.editors.get(&doc)?.clone();
                editor.update(cx, |editor, cx| {
                    if path.is_markdown()
                        && let Some(mode) = position.markdown_view
                    {
                        editor.set_projection(markdown_projection(mode), cx);
                    }
                    editor.restore_view_position(&text_from_saved(position), cx);
                });
            }
            (PaneTab::Pdf(id), Saved::Pdf(position)) => {
                let pdf = target.pdfs.get(&id)?.clone();
                pdf.update(cx, |pdf, cx| pdf.restore_view_position(&position, cx));
            }
            _ => {}
        }
        Some(RestoredTab::Ready(opened))
    }

    /// Adds `path` as the last tab of `pane` with its view attached, leaving
    /// the active pane, the panels and the focus alone.
    fn open_tab_quietly(
        &mut self,
        pane: usize,
        path: &WorkspacePath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<PaneTab, ShellError> {
        let tab = if path.is_pdf() {
            let id = self.register_pdf(pane, path, cx)?;
            self.attach_pdf_in(pane, id, window, cx)?;
            PaneTab::Pdf(id)
        } else {
            let open = self.open.as_ref().ok_or(ShellError::NoWorkspace)?;
            let model = open.model.clone();
            let doc = model.update(cx, |model, _| model.session_mut().open_document(path))?;
            self.attach_editor_in(pane, doc, window, cx)?;
            PaneTab::Document(doc)
        };
        let open = self.open.as_mut().ok_or(ShellError::NoWorkspace)?;
        open.panes[pane].open_tab_before(tab, None);
        Ok(tab)
    }

    /// The sandboxed path of a saved tab, if its file still exists.
    fn restorable_path(&self, saved: &str, cx: &Context<Self>) -> Option<WorkspacePath> {
        let session = self.open.as_ref()?.model.read(cx).session();
        let path = session.resolve(saved).ok()?;
        session.absolute(&path).is_file().then_some(path)
    }
}
