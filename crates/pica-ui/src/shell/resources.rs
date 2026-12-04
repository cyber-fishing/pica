//! The single asynchronous open router for non-Markdown/non-PDF resources.
//! Requests retain workspace generation and stable pane identity so stale
//! classifications can never publish into a replacement workspace or pane.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui::{AppContext, Context, Entity, Window};
use pica_buffer::BufferOffset;
use pica_editor::ProjectionPolicy;
use pica_workspace::{
    ClassifiedResource, DocumentId, MediaProbeError, ResourceClass, WorkspacePath,
};

use super::closed_tabs::ClosedTab;
use super::navigation::{Location, Spot};
use super::preview::PreviewOrigin;
use super::split::TabSlot;
use super::{PaneTab, ResourceId, ShellError, WorkbenchView};
use crate::resource::{ResourceEvent, ResourceView};

const MAX_PENDING_RESOURCES: usize = 64;
const RESOURCE_OPEN_DEADLINE: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpenSource {
    FileTree,
    TreePreview(PreviewOrigin),
    QuickOpen,
    MarkdownLink,
    Ipc,
    DragDrop,
    SessionRestore,
    ReopenClosed,
    Navigation,
    Split,
    ImageBrowse(ResourceId),
    PlayMedia,
    /// An in-place resource reload, not a user navigation.
    Reload,
    /// A clean generic source document may have changed content kind on disk.
    ExternalChange,
}

#[derive(Clone, Debug)]
pub(crate) struct OpenRequest {
    id: u64,
    workspace_generation: u64,
    media_preview_epoch: u64,
    pane_id: u64,
    path: WorkspacePath,
    slot: TabSlot,
    activate: bool,
    /// Whether this request also makes the target pane the workbench's active
    /// pane. Session restore can activate a tab in a background pane.
    activate_pane: bool,
    source: OpenSource,
    requested_position: Option<Duration>,
    /// A caret to restore only if the current content is still source text.
    requested_offset: Option<(BufferOffset, u32)>,
    /// A clean source document that a non-text result must replace in all panes.
    replace_document: Option<DocumentId>,
    retried: bool,
}

impl OpenSource {
    fn is_preview(self) -> bool {
        matches!(self, Self::TreePreview(_))
    }
}

struct PendingOpen {
    request: OpenRequest,
    deadline: Instant,
}

fn request_spot(request: &OpenRequest) -> Spot {
    match request.requested_offset {
        Some((offset, line)) => Spot::Caret { offset, line },
        None => Spot::Resource {
            position: request.requested_position,
        },
    }
}

#[derive(Default)]
pub(crate) struct ResourceOpens {
    next: u64,
    pending: HashMap<u64, PendingOpen>,
}

impl ResourceOpens {
    pub(super) fn cancel_previews(&mut self, pane_id: u64, except: Option<&WorkspacePath>) {
        self.pending.retain(|_, pending| {
            let request = &pending.request;
            request.pane_id != pane_id
                || match request.source {
                    OpenSource::TreePreview(_) => Some(&request.path) == except,
                    OpenSource::ImageBrowse(_) => false,
                    _ => true,
                }
        });
    }

    fn has_pending_for_pane(&self, pane_id: u64) -> bool {
        self.pending
            .values()
            .any(|pending| pending.request.pane_id == pane_id)
    }

    fn has_pending_restore(&self) -> bool {
        self.pending
            .values()
            .any(|pending| pending.request.source == OpenSource::SessionRestore)
    }

    /// The pending request that opens `path` in pane `pane_id`.
    pub(super) fn pending_id(&self, pane_id: u64, path: &WorkspacePath) -> Option<u64> {
        self.pending
            .iter()
            .find(|(_, pending)| {
                pending.request.pane_id == pane_id && pending.request.path == *path
            })
            .map(|(id, _)| *id)
    }

    /// Whether the request `id` has not finished, expired or been cancelled.
    pub(super) fn is_pending(&self, id: u64) -> bool {
        self.pending.contains_key(&id)
    }

    fn rebase(&mut self, from: &WorkspacePath, to: &WorkspacePath) {
        for pending in self.pending.values_mut() {
            if let Some(path) = pending.request.path.rebase(from, to) {
                pending.request.path = path;
            }
        }
    }

    fn cancel_pane(&mut self, pane_id: u64) -> Vec<OpenRequest> {
        let mut ids: Vec<u64> = self
            .pending
            .iter()
            .filter(|(_, pending)| pending.request.pane_id == pane_id)
            .map(|(id, _)| *id)
            .collect();
        ids.sort_unstable();
        ids.into_iter()
            .filter_map(|id| self.pending.remove(&id))
            .map(|pending| pending.request)
            .collect()
    }
}

impl WorkbenchView {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn open_resource_in_pane(
        &mut self,
        pane: usize,
        path: &WorkspacePath,
        slot: TabSlot,
        activate: bool,
        source: OpenSource,
        requested_position: Option<Duration>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), ShellError> {
        self.open_resource_request(
            pane,
            path,
            slot,
            activate,
            activate,
            source,
            requested_position,
            None,
            None,
            false,
            window,
            cx,
        )
    }

    /// Schedules a resource during session restore. Activating its tab and
    /// activating its pane are independent so background panes stay put.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn restore_resource_in_pane(
        &mut self,
        pane: usize,
        path: &WorkspacePath,
        activate: bool,
        activate_pane: bool,
        requested_position: Option<Duration>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), ShellError> {
        self.open_resource_request(
            pane,
            path,
            TabSlot::End,
            activate,
            activate_pane,
            OpenSource::SessionRestore,
            requested_position,
            None,
            None,
            false,
            window,
            cx,
        )
    }

    /// Routes a non-Markdown caret history item through current content
    /// classification instead of assuming that it is still a text document.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn open_resource_offset_in_pane(
        &mut self,
        pane: usize,
        path: &WorkspacePath,
        offset: BufferOffset,
        line: u32,
        source: OpenSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), ShellError> {
        self.open_resource_request(
            pane,
            path,
            TabSlot::AfterActive,
            true,
            true,
            source,
            None,
            Some((offset, line)),
            None,
            false,
            window,
            cx,
        )
    }

    /// Reclassifies a changed clean generic source document before the ordinary
    /// text reconciler can read a media or binary replacement into its Rope.
    pub(crate) fn reclassify_document(
        &mut self,
        document: DocumentId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.open.as_ref() else {
            return;
        };
        let Some(path) = open
            .model
            .read(cx)
            .session()
            .document_path(document)
            .cloned()
        else {
            return;
        };
        let Some(pane) = open
            .panes
            .iter()
            .position(|pane| pane.editors.contains_key(&document))
        else {
            return;
        };
        self.open_resource_request(
            pane,
            &path,
            TabSlot::AfterActive,
            false,
            false,
            OpenSource::ExternalChange,
            None,
            None,
            Some(document),
            false,
            window,
            cx,
        )
        .ok();
    }

    #[allow(clippy::too_many_arguments)]
    fn open_resource_request(
        &mut self,
        pane: usize,
        path: &WorkspacePath,
        slot: TabSlot,
        activate: bool,
        activate_pane: bool,
        source: OpenSource,
        requested_position: Option<Duration>,
        requested_offset: Option<(BufferOffset, u32)>,
        replace_document: Option<DocumentId>,
        retried: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), ShellError> {
        let open = self.open.as_mut().ok_or(ShellError::NoWorkspace)?;
        if pane >= open.panes.len() {
            return Ok(());
        }
        if replace_document.is_none()
            && let Some(id) = open.resource_paths.get(path).copied()
            && open.panes[pane].all_tabs.contains(PaneTab::Resource(id))
        {
            if matches!(source, OpenSource::ImageBrowse(_))
                && !open.panes[pane].resources.get(&id).is_some_and(|view| {
                    view.read(cx).resource_kind() == Some(pica_media::MediaKind::Image)
                })
            {
                return Ok(());
            }
            if source == OpenSource::PlayMedia
                && !open.panes[pane]
                    .resources
                    .get(&id)
                    .is_some_and(|view| view.read(cx).media_kind().is_some())
            {
                self.report(crate::i18n::tr("media.unrecognised"), cx);
                return Ok(());
            }
            if activate {
                open.panes[pane].all_tabs.activate(PaneTab::Resource(id));
            }
            if activate_pane {
                open.active_pane = pane;
            }
            let target = &mut open.panes[pane];
            let tab = PaneTab::Resource(id);
            if !matches!(source, OpenSource::ImageBrowse(_)) {
                Self::apply_slot(target, tab, slot);
            }
            Self::finish_image_browse(target, source, tab, false);
            let source_view = target.resources.get(&id).cloned();
            if source.is_preview() {
                self.retarget_panels(cx);
            } else {
                if !matches!(source, OpenSource::ImageBrowse(_) | OpenSource::Reload) {
                    self.keep_preview(pane, tab, cx);
                }
                self.retarget(window, cx);
            }
            if let Some(view) = source_view {
                match source {
                    OpenSource::Navigation => {
                        view.update(cx, |view, cx| view.navigate_to(requested_position, cx));
                    }
                    OpenSource::PlayMedia => view.update(cx, |view, cx| view.start_playback(cx)),
                    _ => {}
                }
            }
            return Ok(());
        }
        let pane_id = open.panes[pane].id;
        if let Some(existing) = open
            .resource_opens
            .pending
            .values_mut()
            .find(|pending| pending.request.pane_id == pane_id && pending.request.path == *path)
        {
            if source.is_preview() && !existing.request.source.is_preview() {
                return Ok(());
            }
            existing.request.slot = slot;
            existing.request.media_preview_epoch = self.media_preview_epoch;
            existing.request.activate = activate;
            existing.request.activate_pane = activate_pane;
            existing.request.source = source;
            existing.request.requested_position = requested_position;
            existing.request.requested_offset = requested_offset;
            existing.request.replace_document =
                existing.request.replace_document.or(replace_document);
            return Ok(());
        }
        if open.resource_opens.pending.len() >= MAX_PENDING_RESOURCES {
            if source == OpenSource::ReopenClosed {
                self.nav.closed.push(ClosedTab {
                    view: None,
                    pane_id,
                    place: Location {
                        path: path.clone(),
                        spot: match requested_offset {
                            Some((offset, line)) => Spot::Caret { offset, line },
                            None => Spot::Resource {
                                position: requested_position,
                            },
                        },
                    },
                });
            }
            self.report(crate::i18n::tr("resource.too_many_pending"), cx);
            return Ok(());
        }
        let classifier = open.model.read(cx).session().resource_classifier();
        let workspace_generation = open.generation;
        open.resource_opens.next = open.resource_opens.next.wrapping_add(1);
        let id = open.resource_opens.next;
        let request = OpenRequest {
            id,
            workspace_generation,
            media_preview_epoch: self.media_preview_epoch,
            pane_id,
            path: path.clone(),
            slot,
            activate,
            activate_pane,
            source,
            requested_position,
            requested_offset,
            replace_document,
            retried,
        };
        open.resource_opens.pending.insert(
            id,
            PendingOpen {
                request: request.clone(),
                deadline: Instant::now() + RESOURCE_OPEN_DEADLINE,
            },
        );
        let request_id = request.id;
        cx.spawn_in(window, async move |this, cx| {
            let work_path = request.path.clone();
            let outcome = cx
                .background_executor()
                .spawn(async move { classifier.classify_explicit(&work_path) })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.finish_resource_open(request, outcome, window, cx);
            })
            .ok();
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(RESOURCE_OPEN_DEADLINE).await;
            this.update_in(cx, |this, _, cx| {
                this.expire_resource_open(request_id, cx);
            })
            .ok();
        })
        .detach();
        Ok(())
    }

    fn restore_closed_request(&mut self, request: &OpenRequest) {
        if request.source != OpenSource::ReopenClosed {
            return;
        }
        self.nav.closed.push(ClosedTab {
            view: None,
            pane_id: request.pane_id,
            place: Location {
                path: request.path.clone(),
                spot: request_spot(request),
            },
        });
    }

    fn expire_resource_open(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        let Some(pending) = open.resource_opens.pending.remove(&id) else {
            return;
        };
        self.restore_closed_request(&pending.request);
        self.discard_failed_resource_split(&pending.request, cx);
        let message = crate::i18n::text(
            "resource.open_timeout",
            &[("path".to_owned(), pending.request.path.to_string())],
            &format!("Opening {} timed out", pending.request.path),
        )
        .to_string();
        self.report(message, cx);
        self.finish_restore_tracking(cx);
    }

    fn discard_failed_resource_split(&mut self, request: &OpenRequest, cx: &mut Context<Self>) {
        if request.source == OpenSource::Split
            && let Some(open) = &self.open
            && let Some(pane) = open.pane_index(request.pane_id)
            && open.panes[pane].all_tabs.is_empty()
            && !open.resource_opens.has_pending_for_pane(request.pane_id)
        {
            self.discard_pane(pane, cx);
        }
    }

    fn finish_restore_tracking(&mut self, cx: &mut Context<Self>) {
        let restore_done = self
            .open
            .as_ref()
            .is_some_and(|open| !open.resource_opens.has_pending_restore());
        if self.session.restoring && restore_done {
            self.session.restoring = false;
            self.schedule_session_save(cx);
        }
    }

    fn finish_resource_open(
        &mut self,
        request: OpenRequest,
        outcome: Result<ClassifiedResource, MediaProbeError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.finish_resource_open_inner(request, outcome, window, cx);
        self.finish_restore_tracking(cx);
        // Every classification ends here, even an expired or cancelled one,
        // so a dropped file waiting for this one never waits forever.
        self.open_next_dropped(window, cx);
    }

    fn finish_resource_open_inner(
        &mut self,
        mut request: OpenRequest,
        outcome: Result<ClassifiedResource, MediaProbeError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        if open.generation != request.workspace_generation {
            return;
        }
        let Some(pending) = open.resource_opens.pending.remove(&request.id) else {
            return;
        };
        request = pending.request.clone();
        if Instant::now() > pending.deadline {
            self.restore_closed_request(&request);
            self.discard_failed_resource_split(&request, cx);
            let message = crate::i18n::text(
                "resource.open_timeout",
                &[("path".to_owned(), request.path.to_string())],
                &format!("Opening {} timed out", request.path),
            )
            .to_string();
            self.report(message, cx);
            return;
        }
        let Some(pane) = open.pane_index(request.pane_id) else {
            self.restore_closed_request(&request);
            return;
        };
        if let OpenSource::TreePreview(origin) = request.source
            && !origin.is_current(open, pane, &request.path, window, cx)
        {
            return;
        }
        if let OpenSource::ImageBrowse(id) = request.source
            && (open.active_pane != pane
                || open.panes[pane].all_tabs.active() != Some(PaneTab::Resource(id)))
        {
            return;
        }
        if request.media_preview_epoch != self.media_preview_epoch
            && outcome
                .as_ref()
                .is_ok_and(|result| crate::resource::is_media_class(&result.class))
        {
            self.restore_closed_request(&request);
            self.discard_failed_resource_split(&request, cx);
            return;
        }
        let classified = match outcome {
            Ok(classified) if classified.path == request.path && classified.is_current() => {
                classified
            }
            Ok(_)
                if !request.retried && request.media_preview_epoch == self.media_preview_epoch =>
            {
                self.open_resource_request(
                    pane,
                    &request.path,
                    request.slot,
                    request.activate,
                    request.activate_pane,
                    request.source,
                    request.requested_position,
                    request.requested_offset,
                    request.replace_document,
                    true,
                    window,
                    cx,
                )
                .ok();
                return;
            }
            Ok(_) => {
                self.restore_closed_request(&request);
                self.discard_failed_resource_split(&request, cx);
                let message = crate::i18n::text(
                    "resource.changed_while_opening",
                    &[("path".to_owned(), request.path.to_string())],
                    &format!("{} changed while it was opening", request.path),
                )
                .to_string();
                self.report(message, cx);
                return;
            }
            Err(error) => {
                self.restore_closed_request(&request);
                self.discard_failed_resource_split(&request, cx);
                let message = crate::i18n::text(
                    "resource.open_failed",
                    &[
                        ("path".to_owned(), request.path.to_string()),
                        ("error".to_owned(), error.to_string()),
                    ],
                    &format!("Cannot open {}: {error}", request.path),
                )
                .to_string();
                self.report(message, cx);
                return;
            }
        };
        if matches!(request.source, OpenSource::ImageBrowse(_))
            && !matches!(&classified.class, ResourceClass::Image(_))
        {
            return;
        }
        if request.source == OpenSource::PlayMedia
            && !matches!(
                &classified.class,
                ResourceClass::Audio(_) | ResourceClass::Video(_)
            )
        {
            self.report(crate::i18n::tr("media.unrecognised"), cx);
            return;
        }
        if request.replace_document.is_some() {
            let path = classified.path.clone();
            if let Err(error) = self.publish_external_resource(request, classified, window, cx) {
                self.report_cannot_open(&path, &error, cx);
            }
            return;
        }
        let path = classified.path.clone();
        let (root, config) = {
            let Some(open) = self.open.as_ref() else {
                return;
            };
            let model = open.model.read(cx);
            (
                model.session().root().to_path_buf(),
                *model.session().config(),
            )
        };
        let navigating = request.source == OpenSource::Navigation;
        if navigating {
            self.nav.replaying = true;
        }
        let result = match classified.class {
            ResourceClass::Text(loaded) => {
                self.publish_text_resource(pane, &request, *loaded, window, cx)
            }
            ResourceClass::Audio(probe) | ResourceClass::Video(probe) => self
                .publish_readonly_resource(
                    pane,
                    &request,
                    |cx| {
                        ResourceView::media(
                            &root,
                            config,
                            path.clone(),
                            probe,
                            classified.real.clone(),
                            request.requested_position,
                            request.activate,
                            cx,
                        )
                    },
                    window,
                    cx,
                ),
            ResourceClass::Image(_) => self.publish_readonly_resource(
                pane,
                &request,
                |cx| ResourceView::image(&root, config, path.clone(), cx),
                window,
                cx,
            ),
            ResourceClass::Binary(reason) => self.publish_readonly_resource(
                pane,
                &request,
                |cx| ResourceView::binary(&root, config, path.clone(), reason, cx),
                window,
                cx,
            ),
        };
        if navigating {
            self.nav.replaying = false;
            if result.is_ok()
                && let Some(now) = self.current_location(cx)
                && now.path == path
            {
                self.nav.history.update_current(now);
            }
        }
        if let Err(error) = result {
            self.discard_failed_resource_split(&request, cx);
            self.report_cannot_open(&path, &error, cx);
        } else if !request.source.is_preview() {
            self.note_opened(&path);
        }
    }

    fn publish_text_resource(
        &mut self,
        pane: usize,
        request: &OpenRequest,
        loaded: pica_workspace::LoadedDocument,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), ShellError> {
        let open = self.open.as_ref().ok_or(ShellError::NoWorkspace)?;
        let doc = open
            .model
            .update(cx, |model, _| model.session_mut().finish_open(loaded))?;
        self.attach_editor_in(pane, doc, window, cx)?;
        if let Some(editor) = self
            .open
            .as_ref()
            .and_then(|open| open.panes[pane].editors.get(&doc))
        {
            editor.update(cx, |editor, cx| {
                editor.set_projection(ProjectionPolicy::RawSource, cx)
            });
        }
        let tab = PaneTab::Document(doc);
        if let OpenSource::TreePreview(origin) = request.source {
            self.finish_file_preview(pane, tab, origin, window, cx);
            return Ok(());
        }
        self.keep_preview(pane, tab, cx);
        let open = self.open.as_mut().ok_or(ShellError::NoWorkspace)?;
        if request.activate_pane {
            open.active_pane = pane;
        }
        if request.activate {
            open.panes[pane].open_document(doc);
        } else {
            let previous = open.panes[pane].all_tabs.active();
            open.panes[pane].open_document(doc);
            if let Some(previous) = previous {
                open.panes[pane].all_tabs.activate(previous);
            }
        }
        Self::apply_slot(&mut open.panes[pane], tab, request.slot);
        self.retarget(window, cx);
        if let Some((offset, _)) = request.requested_offset {
            self.place_caret(offset, true, window, cx);
        }
        Ok(())
    }

    /// Publishes the result of a clean generic source file's external type
    /// change. Text still uses the ordinary reconciler; non-text replaces every
    /// pane's editor without creating ClosedTab or media undo entries.
    fn publish_external_resource(
        &mut self,
        request: OpenRequest,
        classified: ClassifiedResource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), ShellError> {
        let Some(document) = request.replace_document else {
            return Ok(());
        };
        let open = self.open.as_ref().ok_or(ShellError::NoWorkspace)?;
        let (valid, dirty, saving, root, config) = {
            let session = open.model.read(cx).session();
            (
                session.document_path(document) == Some(&request.path),
                session
                    .document(document)
                    .is_some_and(|document| document.is_dirty()),
                session.is_saving(document),
                session.root().to_path_buf(),
                *session.config(),
            )
        };
        if !valid {
            return Ok(());
        }
        if matches!(classified.class, ResourceClass::Text(_)) || dirty || saving {
            self.refresh_document(document, cx);
            return Ok(());
        }

        let active_pane = open.active_pane;
        let active_pane_id = open.panes[active_pane].id;
        let placements: Vec<(u64, TabSlot, bool, bool)> = open
            .panes
            .iter()
            .enumerate()
            .filter_map(|(index, pane)| {
                let tabs = pane.all_tabs.tabs();
                let position = tabs
                    .iter()
                    .position(|tab| *tab == PaneTab::Document(document))?;
                let next = tabs.get(position + 1).copied();
                Some((
                    pane.id,
                    next.map_or(TabSlot::End, TabSlot::Before),
                    pane.all_tabs.active() == Some(PaneTab::Document(document)),
                    index == active_pane,
                ))
            })
            .collect();
        if placements.is_empty() {
            return Ok(());
        }

        let old_replaying = self.nav.replaying;
        self.nav.replaying = true;
        for (pane_id, _, _, _) in &placements {
            if let Some(pane) = self
                .open
                .as_ref()
                .and_then(|open| open.pane_index(*pane_id))
            {
                self.remove_tab_from_pane(pane, document, window, cx);
            }
        }
        let mut first_error = None;
        for (pane_id, slot, activate, was_active_pane) in placements {
            let Some(pane) = self.open.as_ref().and_then(|open| open.pane_index(pane_id)) else {
                continue;
            };
            let local = OpenRequest {
                pane_id,
                slot,
                activate,
                activate_pane: activate && was_active_pane && pane_id == active_pane_id,
                requested_position: None,
                requested_offset: None,
                replace_document: None,
                ..request.clone()
            };
            let path = classified.path.clone();
            let real = classified.real.clone();
            let result = self.publish_readonly_resource(
                pane,
                &local,
                |cx| match &classified.class {
                    ResourceClass::Audio(probe) | ResourceClass::Video(probe) => {
                        ResourceView::media(
                            &root,
                            config,
                            path,
                            probe.clone(),
                            real,
                            None,
                            activate,
                            cx,
                        )
                    }
                    ResourceClass::Image(_) => ResourceView::image(&root, config, path, cx),
                    ResourceClass::Binary(reason) => {
                        ResourceView::binary(&root, config, path, *reason, cx)
                    }
                    ResourceClass::Text(_) => unreachable!("text returned above"),
                },
                window,
                cx,
            );
            if let Err(error) = result
                && first_error.is_none()
            {
                first_error = Some(error);
            }
        }
        self.nav.replaying = old_replaying;
        if let Some(now) = self.current_location(cx)
            && now.path == request.path
        {
            self.nav.history.update_current(now);
        }
        first_error.map_or(Ok(()), Err)
    }

    fn publish_readonly_resource(
        &mut self,
        pane: usize,
        request: &OpenRequest,
        make: impl FnOnce(&mut gpui::Context<ResourceView>) -> ResourceView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), ShellError> {
        let open = self.open.as_mut().ok_or(ShellError::NoWorkspace)?;
        let path = request.path.clone();
        let id = open.resource_paths.get(&path).copied().unwrap_or_else(|| {
            let id = ResourceId(open.next_resource_id);
            open.next_resource_id = open.next_resource_id.wrapping_add(1);
            open.resource_paths.insert(path.clone(), id);
            id
        });
        if open.panes[pane].resources.contains_key(&id) {
            if request.activate {
                open.panes[pane].open_resource(id);
            }
            if request.activate_pane {
                open.active_pane = pane;
            }
            Self::apply_slot(&mut open.panes[pane], PaneTab::Resource(id), request.slot);
            self.retarget(window, cx);
            return Ok(());
        }
        let view = cx.new(make);
        let subscription =
            cx.subscribe_in(
                &view,
                window,
                move |this, view, event, window, cx| match event {
                    ResourceEvent::Reopen => this.reopen_resource(id, window, cx),
                    ResourceEvent::BrowseImage(path) => {
                        this.browse_image(id, view, path, window, cx);
                    }
                },
            );
        let visible = request.activate || open.panes[pane].all_tabs.is_empty();
        view.update(cx, |view, cx| {
            view.set_preview_viewport(window, cx);
            view.set_visible(visible, cx);
            if request.source == OpenSource::PlayMedia {
                view.start_playback(cx);
            }
        });
        let pane_state = &mut open.panes[pane];
        pane_state.resources.insert(id, view);
        pane_state.resource_events.insert(id, subscription);
        let tab = PaneTab::Resource(id);
        if let OpenSource::TreePreview(origin) = request.source {
            self.finish_file_preview(pane, tab, origin, window, cx);
            return Ok(());
        }
        let previous = pane_state.all_tabs.active();
        pane_state.open_resource(id);
        if !request.activate {
            if let Some(previous) = previous {
                pane_state.all_tabs.activate(previous);
            }
        } else if request.activate_pane {
            open.active_pane = pane;
        }
        Self::apply_slot(pane_state, tab, request.slot);
        Self::finish_image_browse(pane_state, request.source, tab, true);
        self.retarget(window, cx);
        Ok(())
    }

    pub(crate) fn set_media_preview(
        &mut self,
        enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.media_preview_epoch = self.media_preview_epoch.wrapping_add(1);
        let Some(open) = &self.open else { return };
        let tabs: Vec<_> = open
            .panes
            .iter()
            .flat_map(|pane| {
                pane.resources
                    .iter()
                    .map(|(&id, view)| (pane.id, id, view.clone()))
            })
            .collect();
        for (pane, id, view) in tabs {
            if !enabled && view.read(cx).resource_kind().is_some() {
                if let Some(index) = self.open.as_ref().and_then(|open| open.pane_index(pane)) {
                    self.close_resource_in_pane(index, id, window, cx);
                }
            } else {
                view.update(cx, |view, cx| view.set_preview_enabled(enabled, cx));
            }
        }
        cx.notify();
    }

    pub(super) fn play_media_file(
        &mut self,
        path: &WorkspacePath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !crate::resource::PLUGIN.enabled(cx) {
            self.report(crate::i18n::tr("settings.plugin_enable_media_preview"), cx);
            return;
        }
        let Some(pane) = self.open.as_ref().map(|open| open.active_pane) else {
            return;
        };
        if let Err(error) = self.open_resource_in_pane(
            pane,
            path,
            TabSlot::AfterActive,
            true,
            OpenSource::PlayMedia,
            None,
            window,
            cx,
        ) {
            self.report_cannot_open(path, &error, cx);
        }
    }

    fn browse_image(
        &mut self,
        id: ResourceId,
        origin: &Entity<ResourceView>,
        path: &WorkspacePath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.open.as_ref() else {
            return;
        };
        if !open.active_resource().is_some_and(|(active_id, active)| {
            active_id == id && active == origin && active.read(cx).path() != path
        }) {
            return;
        }
        let pane = open.active_pane;
        if let Err(error) = self.open_resource_in_pane(
            pane,
            path,
            TabSlot::Before(PaneTab::Resource(id)),
            true,
            OpenSource::ImageBrowse(id),
            None,
            window,
            cx,
        ) {
            self.report_cannot_open(path, &error, cx);
        }
    }

    fn finish_image_browse(
        pane: &mut super::EditorPane,
        source: OpenSource,
        tab: PaneTab,
        new: bool,
    ) {
        if let OpenSource::ImageBrowse(id) = source {
            if new && pane.preview_tab == Some(PaneTab::Resource(id)) {
                pane.preview_tab = Some(tab);
            }
            pane.resources.remove(&id);
            pane.resource_events.remove(&id);
            pane.close_resource(id);
        }
    }

    fn apply_slot(pane: &mut super::EditorPane, tab: PaneTab, slot: TabSlot) {
        match slot {
            TabSlot::AfterActive => {}
            TabSlot::Before(before) => pane.move_tab_before(tab, Some(before)),
            TabSlot::End => pane.move_tab_before(tab, None),
        }
    }

    pub(crate) fn activate_resource_in_pane(
        &mut self,
        pane: usize,
        id: ResourceId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        if pane >= open.panes.len() || !open.panes[pane].resources.contains_key(&id) {
            return;
        }
        open.active_pane = pane;
        open.panes[pane].open_resource(id);
        self.retarget(window, cx);
    }

    pub(crate) fn close_resource_in_pane(
        &mut self,
        pane: usize,
        id: ResourceId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        if pane >= open.panes.len() || !open.panes[pane].resources.contains_key(&id) {
            return;
        }
        let focused = open.active_pane == pane
            && open.panes[pane].all_tabs.active() == Some(PaneTab::Resource(id));
        self.remember_closed(pane, PaneTab::Resource(id), cx);
        let Some(open) = self.open.as_mut() else {
            return;
        };
        open.panes[pane].resources.remove(&id);
        open.panes[pane].resource_events.remove(&id);
        open.panes[pane].close_resource(id);
        if focused {
            self.retarget(window, cx);
        } else {
            self.retarget_panels(cx);
        }
        self.close_pane_if_empty(pane, window, cx);
    }

    fn reopen_resource(&mut self, id: ResourceId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        let Some((pane, path, position, next)) =
            open.panes.iter().enumerate().find_map(|(index, pane)| {
                let view = pane.resources.get(&id)?;
                let tabs = pane.all_tabs.tabs();
                let next = tabs
                    .iter()
                    .position(|tab| *tab == PaneTab::Resource(id))
                    .and_then(|position| tabs.get(position + 1))
                    .copied();
                Some((
                    index,
                    view.read(cx).path().clone(),
                    view.read(cx).position(),
                    next,
                ))
            })
        else {
            return;
        };
        // This is an in-place type change, not a user close: do not add a
        // ClosedTab entry or discard the now-empty target pane.
        open.panes[pane].resources.remove(&id);
        open.panes[pane].resource_events.remove(&id);
        open.panes[pane].close_resource(id);
        open.active_pane = pane;
        let slot = next.map_or(super::split::TabSlot::End, super::split::TabSlot::Before);
        self.open_resource_in_pane(
            pane,
            &path,
            slot,
            true,
            OpenSource::Reload,
            position,
            window,
            cx,
        )
        .ok();
    }

    /// Keeps stable identities and pane-local views across a tree rename. The
    /// player is released because its canonical URL is no longer current.
    pub(super) fn rename_resources(
        &mut self,
        from: &WorkspacePath,
        to: &WorkspacePath,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        let moved: HashMap<WorkspacePath, ResourceId> = open
            .resource_paths
            .drain()
            .map(|(path, id)| {
                let path = path.rebase(from, to).unwrap_or(path);
                (path, id)
            })
            .collect();
        open.resource_paths = moved;
        open.resource_opens.rebase(from, to);
        for pane in &mut open.panes {
            for view in pane.resources.values() {
                let old = view.read(cx).path().clone();
                if let Some(path) = old.rebase(from, to) {
                    view.update(cx, |view, cx| view.renamed(path, cx));
                }
            }
        }
    }

    pub(crate) fn cancel_resource_opens_for_pane(&mut self, pane_id: u64, cx: &mut Context<Self>) {
        let cancelled = if let Some(open) = self.open.as_mut() {
            // An external type change belongs to the shared document, not to the
            // pane that happened to schedule it. Keep the same pending request
            // and deadline alive when another view of that document survives.
            let moves: Vec<(u64, u64)> =
                open.resource_opens
                    .pending
                    .iter()
                    .filter_map(|(id, pending)| {
                        let request = &pending.request;
                        if request.pane_id != pane_id {
                            return None;
                        }
                        let document = request.replace_document?;
                        let target = open.panes.iter().find(|pane| {
                            pane.id != pane_id && pane.editors.contains_key(&document)
                        })?;
                        Some((*id, target.id))
                    })
                    .collect();
            for (id, target) in moves {
                if let Some(pending) = open.resource_opens.pending.get_mut(&id) {
                    pending.request.pane_id = target;
                }
            }
            open.resource_opens.cancel_pane(pane_id)
        } else {
            Vec::new()
        };
        for request in &cancelled {
            self.restore_closed_request(request);
        }
        self.finish_restore_tracking(cx);
    }

    pub(crate) fn sync_resource_visibility(&mut self, cx: &mut Context<Self>) {
        let Some(open) = self.open.as_mut() else {
            return;
        };
        for pane in &mut open.panes {
            let active = pane.all_tabs.active();
            for (id, view) in &pane.resources {
                let visible = active == Some(PaneTab::Resource(*id));
                view.update(cx, |view, cx| view.set_visible(visible, cx));
            }
        }
    }

    pub(super) fn has_pending_resource_open(&self, pane_id: u64) -> bool {
        self.open
            .as_ref()
            .is_some_and(|open| open.resource_opens.has_pending_for_pane(pane_id))
    }

    pub(super) fn has_pending_resource_restore(&self) -> bool {
        self.open
            .as_ref()
            .is_some_and(|open| open.resource_opens.has_pending_restore())
    }

    /// Test seam: pending resource requests and restorable closed tabs.
    #[doc(hidden)]
    #[must_use]
    pub fn resource_router_counts_for_test(&self) -> (usize, usize) {
        (
            self.open
                .as_ref()
                .map_or(0, |open| open.resource_opens.pending.len()),
            self.nav.closed.len(),
        )
    }

    /// Test seam: expire current requests before their classification can run.
    #[doc(hidden)]
    pub fn expire_resource_opens_for_test(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<u64> = self
            .open
            .as_ref()
            .map(|open| open.resource_opens.pending.keys().copied().collect())
            .unwrap_or_default();
        for id in ids {
            self.expire_resource_open(id, cx);
        }
    }

    /// Test seam: whether an asynchronous restore still suppresses saving.
    #[doc(hidden)]
    #[must_use]
    pub fn session_restoring_for_test(&self) -> bool {
        self.session.restoring
    }

    /// Test seam: the active standalone resource entity.
    #[doc(hidden)]
    pub fn active_resource_view_for_test(&self) -> Option<Entity<ResourceView>> {
        self.open
            .as_ref()?
            .active_resource()
            .map(|(_, view)| view.clone())
    }
}
