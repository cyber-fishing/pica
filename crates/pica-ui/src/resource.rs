//! Standalone read-only workspace resources: image previews, audio/video
//! players and binary feedback. Media bytes never enter `DocumentSession`.
//! The view reuses the embed `PlayerStore`, controls, painting and backend.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

mod image_viewport;

pub(crate) const PLUGIN: crate::official_plugins::OfficialPlugin =
    crate::official_plugins::OfficialPlugin {
        id: "media_preview",
        title_key: "settings.plugin_media_preview",
        description_key: "settings.plugin_media_preview_description",
        category: crate::official_plugins::PluginCategory::Browse,
        use_hint_key: "settings.plugin_media_preview_use",
        contributions: &[crate::official_plugins::Contribution::WorkbenchActivation(
            |view, enabled, window, cx| view.set_media_preview(enabled, window, cx),
        )],
    };

pub(crate) fn is_media_class(class: &ResourceClass) -> bool {
    matches!(
        class,
        ResourceClass::Image(_) | ResourceClass::Audio(_) | ResourceClass::Video(_)
    )
}
use image_viewport::{ImageSwipe, ImageViewport};
use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, Context, DispatchPhase, Element, ElementId, Entity, EventEmitter, FocusHandle,
    Focusable, GlobalElementId, InspectorElementId, InteractiveElement, IntoElement, KeyDownEvent,
    LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, PinchEvent,
    Pixels, Render, ScrollEvent, ScrollSource, Style, Styled, TouchPhase, Window,
    accesskit::ActionData, canvas, div, px, relative,
};
use pica_media::{Command, MediaKind, PlaybackState, PlayerSnapshot, key_command};
use pica_workspace::{
    BinaryReason, MediaProbeError, MediaProber, ResolvedMedia, ResourceClass, ResourceClassifier,
    WorkspaceConfig, WorkspacePath,
};

use crate::components::{Button, ButtonKind};
use crate::i18n;
use crate::media::{
    AccessibleControl, AccessibleNode, Controls, MediaImage, MediaKey, PlayerDrag, PlayerPaint,
    PlayerStore, PlayerView, Slider, ViewState, accessibility_command, accessibility_slider,
    backend_of, load_preview_image, paint_player, register_resource_actions,
    write_player_accessibility,
};
use crate::render_queue::Slot;
use crate::theme::Theme;

const BUSY_POLL: Duration = Duration::from_millis(33);
const AUDIO_HEIGHT: f32 = 56.0;
const PREVIEW_GROWTH_STEP: u32 = 256;
const MAX_PREVIEW: (u32, u32) = (
    pica_media::MAX_RASTER_DIMENSION,
    pica_media::MAX_RASTER_DIMENSION,
);

/// Actions affecting the pane tab and routed by the workbench.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResourceEvent {
    /// The file now contains source text; replace this tab through the router.
    Reopen,
    /// Replace the current tab with an adjacent image.
    BrowseImage(WorkspacePath),
}

#[derive(Clone, Debug)]
enum UnsupportedKind {
    Binary(BinaryReason),
    Missing,
    Unsafe,
    NotAFile,
    Io,
    Changed,
    MediaDisabled,
}

enum Body {
    Image(Option<Slot<Arc<MediaImage>>>),
    Media {
        kind: MediaKind,
        resolved: Option<ResolvedMedia>,
        opened: bool,
    },
    Unsupported(UnsupportedKind),
}

/// One pane-local view of a read-only resource. Views of the same `ResourceId`
/// in different panes deliberately own different `PlayerStore`s.
pub struct ResourceView {
    root: PathBuf,
    config: WorkspaceConfig,
    path: WorkspacePath,
    focus_handle: FocusHandle,
    backend: Rc<dyn pica_media::MediaBackend>,
    players: PlayerStore,
    key: MediaKey,
    body: Body,
    adjacent_images: [Option<WorkspacePath>; 2],
    image_viewport: ImageViewport,
    image_bounds: Rc<Cell<Bounds<Pixels>>>,
    image_swipe: Option<ImageSwipe>,
    preview_limit: (u32, u32),
    visible: bool,
    timer_running: bool,
    generation: u64,
    requested_position: Option<Duration>,
    requested_play: bool,
    bounds: Rc<Cell<[f32; 4]>>,
    drag: Option<PlayerDrag>,
}

impl ResourceView {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn media(
        root: &Path,
        config: WorkspaceConfig,
        path: WorkspacePath,
        probe: pica_media::MediaProbe,
        real: PathBuf,
        requested_position: Option<Duration>,
        visible: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        if !PLUGIN.enabled(cx) {
            return Self::read_only(
                root,
                config,
                path,
                Body::Unsupported(UnsupportedKind::MediaDisabled),
                cx,
            );
        }
        let key = MediaKey::new(root, root.join(path.as_str()));
        let mut view = Self {
            root: root.to_path_buf(),
            config,
            path,
            focus_handle: cx.focus_handle(),
            backend: backend_of(cx),
            players: PlayerStore::new(backend_of(cx)),
            key,
            body: Body::Media {
                kind: probe.kind,
                resolved: Some(ResolvedMedia { real, probe }),
                opened: false,
            },
            adjacent_images: [None, None],
            image_viewport: ImageViewport::default(),
            image_bounds: Rc::default(),
            image_swipe: None,
            preview_limit: MAX_PREVIEW,
            visible,
            timer_running: false,
            generation: 0,
            requested_position,
            requested_play: false,
            bounds: Rc::new(Cell::new([0.0; 4])),
            drag: None,
        };
        if visible {
            view.open_player(cx);
        }
        cx.on_release(|this, cx| this.release_image(cx)).detach();
        view
    }

    pub(crate) fn image(
        root: &Path,
        config: WorkspaceConfig,
        path: WorkspacePath,
        cx: &mut Context<Self>,
    ) -> Self {
        let body = if PLUGIN.enabled(cx) {
            Body::Image(None)
        } else {
            Body::Unsupported(UnsupportedKind::MediaDisabled)
        };
        Self::read_only(root, config, path, body, cx)
    }

    pub(crate) fn binary(
        root: &Path,
        config: WorkspaceConfig,
        path: WorkspacePath,
        reason: BinaryReason,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::read_only(
            root,
            config,
            path,
            Body::Unsupported(UnsupportedKind::Binary(reason)),
            cx,
        )
    }

    fn read_only(
        root: &Path,
        config: WorkspaceConfig,
        path: WorkspacePath,
        body: Body,
        cx: &mut Context<Self>,
    ) -> Self {
        let key = MediaKey::new(root, root.join(path.as_str()));
        let backend = backend_of(cx);
        cx.on_release(|this, cx| this.release_image(cx)).detach();
        Self {
            root: root.to_path_buf(),
            config,
            path,
            focus_handle: cx.focus_handle(),
            players: PlayerStore::new(backend.clone()),
            key,
            backend,
            body,
            adjacent_images: [None, None],
            image_viewport: ImageViewport::default(),
            image_bounds: Rc::default(),
            image_swipe: None,
            preview_limit: MAX_PREVIEW,
            visible: false,
            timer_running: false,
            generation: 0,
            requested_position: None,
            requested_play: false,
            bounds: Rc::new(Cell::new([0.0; 4])),
            drag: None,
        }
    }

    pub(crate) fn set_preview_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.generation = self.generation.wrapping_add(1);
        if enabled
            && self.visible
            && matches!(self.body, Body::Unsupported(UnsupportedKind::MediaDisabled))
        {
            self.refresh(cx);
        }
    }

    /// The workspace-relative file shown by this view.
    #[must_use]
    pub fn path(&self) -> &WorkspacePath {
        &self.path
    }

    /// The focus target used by pane activation and keyboard playback.
    #[must_use]
    pub fn focus(&self) -> &FocusHandle {
        &self.focus_handle
    }

    #[must_use]
    pub(crate) fn media_kind(&self) -> Option<MediaKind> {
        match self.body {
            Body::Media { kind, .. } => Some(kind),
            Body::Image(_) | Body::Unsupported(_) => None,
        }
    }

    pub(crate) fn resource_kind(&self) -> Option<MediaKind> {
        match self.body {
            Body::Media { kind, .. } => Some(kind),
            Body::Image(_) => Some(MediaKind::Image),
            Body::Unsupported(_) => None,
        }
    }

    /// Current playback position for split, navigation and session snapshots.
    #[must_use]
    pub fn position(&self) -> Option<Duration> {
        match self.players.view(&self.key)?.state {
            ViewState::Ready(snapshot) => Some(snapshot.position),
            ViewState::Loading | ViewState::Failed(_) => None,
        }
    }

    /// Hidden standalone media pauses and eventually stops its busy timer.
    /// Returning to the tab opens a lazy player if needed but never auto-plays.
    pub(crate) fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        if visible {
            if PLUGIN.enabled(cx)
                && matches!(self.body, Body::Unsupported(UnsupportedKind::MediaDisabled))
            {
                self.refresh(cx);
            }
            if matches!(self.body, Body::Media { opened: false, .. }) {
                self.open_player(cx);
            }
            if self.media_kind().is_some() {
                self.ensure_timer(cx);
            }
            self.load_preview(cx);
        } else {
            if self.position().is_some()
                && matches!(self.player_view().map(|view| view.state), Some(ViewState::Ready(ref snapshot)) if snapshot.state == pica_media::PlaybackState::Playing)
            {
                self.players.command(&self.key, Command::TogglePlay);
            }
            self.requested_play = false;
            self.drag = None;
            self.players.cancel_scrub();
            self.release_image(cx);
        }
        cx.notify();
    }

    /// Reprobes after a watcher or window-activation change. Old player frames
    /// and failures are dropped before the new generation can publish.
    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        self.refresh_once(false, cx);
    }

    fn refresh_once(&mut self, retried: bool, cx: &mut Context<Self>) {
        self.requested_position = self.position().or(self.requested_position);
        // Stop using the old URL before classification. No old frame, duration
        // or error is allowed to survive into the next resource generation.
        self.requested_play = false;
        self.release_player();
        self.release_image(cx);
        self.image_viewport = ImageViewport::default();
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let classifier = ResourceClassifier::new(self.root.clone(), self.config);
        let path = self.path.clone();
        cx.spawn(async move |this, cx| {
            let work_path = path.clone();
            let outcome = cx
                .background_executor()
                .spawn(async move { classifier.classify_explicit(&work_path) })
                .await;
            this.update(cx, |this, cx| {
                if this.generation == generation {
                    this.reclassified(outcome, retried, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn renamed(&mut self, path: WorkspacePath, cx: &mut Context<Self>) {
        self.requested_position = self.position().or(self.requested_position);
        self.path = path;
        self.key = MediaKey::new(&self.root, self.root.join(self.path.as_str()));
        self.release_player();
        self.refresh(cx);
    }

    fn reclassified(
        &mut self,
        outcome: Result<pica_workspace::ClassifiedResource, MediaProbeError>,
        retried: bool,
        cx: &mut Context<Self>,
    ) {
        if let Ok(classified) = &outcome
            && (classified.path != self.path || !classified.is_current())
        {
            if retried {
                self.body = Body::Unsupported(UnsupportedKind::Changed);
                self.requested_position = None;
                cx.notify();
            } else {
                self.refresh_once(true, cx);
            }
            return;
        }
        if !PLUGIN.enabled(cx)
            && outcome
                .as_ref()
                .is_ok_and(|result| is_media_class(&result.class))
        {
            self.body = Body::Unsupported(UnsupportedKind::MediaDisabled);
            self.requested_position = None;
            cx.notify();
            return;
        }
        let keeps_position = matches!(
            &outcome,
            Ok(classified)
                if matches!(&classified.class, ResourceClass::Audio(_) | ResourceClass::Video(_))
        );
        if !keeps_position {
            self.requested_position = None;
        }
        match outcome {
            Ok(classified) => match classified.class {
                ResourceClass::Audio(probe) | ResourceClass::Video(probe) => {
                    self.body = Body::Media {
                        kind: probe.kind,
                        resolved: Some(ResolvedMedia {
                            real: classified.real,
                            probe,
                        }),
                        opened: false,
                    };
                    if self.visible {
                        self.open_player(cx);
                    }
                }
                ResourceClass::Image(_) => {
                    self.body = Body::Image(None);
                    self.load_preview(cx);
                }
                ResourceClass::Binary(reason) => {
                    self.body = Body::Unsupported(UnsupportedKind::Binary(reason));
                }
                ResourceClass::Text(_) => {
                    cx.emit(ResourceEvent::Reopen);
                    return;
                }
            },
            Err(MediaProbeError::Missing) => {
                self.body = Body::Unsupported(UnsupportedKind::Missing);
            }
            Err(MediaProbeError::Unsafe) => {
                self.body = Body::Unsupported(UnsupportedKind::Unsafe);
            }
            Err(MediaProbeError::NotAFile) => {
                self.body = Body::Unsupported(UnsupportedKind::NotAFile);
            }
            Err(MediaProbeError::Io(_)) => {
                self.body = Body::Unsupported(UnsupportedKind::Io);
            }
            Err(MediaProbeError::Unrecognised) => {
                self.body = Body::Unsupported(UnsupportedKind::Io);
            }
        }
        cx.notify();
    }

    pub(crate) fn set_preview_viewport(&mut self, window: &Window, cx: &mut Context<Self>) {
        let viewport = window.viewport_size();
        let physical = |logical: Pixels| {
            ((f32::from(logical) * window.scale_factor()).ceil() as u32)
                .clamp(1, pica_media::MAX_RASTER_DIMENSION)
                .next_multiple_of(PREVIEW_GROWTH_STEP)
        };
        let bound = (physical(viewport.width), physical(viewport.height));
        let grew = bound.0 > self.preview_limit.0 || bound.1 > self.preview_limit.1;
        self.preview_limit = bound;
        if grew && self.visible && matches!(self.body, Body::Image(Some(_))) {
            self.release_image(cx);
            self.load_preview(cx);
        }
    }

    fn load_preview(&mut self, cx: &mut Context<Self>) {
        if !self.visible || !matches!(self.body, Body::Image(None)) {
            return;
        }
        self.body = Body::Image(Some(Slot::Pending));
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let key = self.key.clone();
        let path = self.path.clone();
        let prober = MediaProber::new(self.root.clone(), self.config);
        let limit = self.preview_limit;
        cx.spawn(async move |this, cx| {
            let image = cx
                .background_executor()
                .spawn(async move { load_preview_image(&key, limit) })
                .await;
            let keep = this
                .update(cx, |this, cx| {
                    if this.generation != generation || !this.visible {
                        return false;
                    }
                    this.body = Body::Image(Some(match image {
                        Ok(image) => Slot::Ready(Arc::new(image)),
                        Err(error) => Slot::Failed(error.to_string().into()),
                    }));
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if !keep {
                return;
            }
            let adjacent_images = cx
                .background_executor()
                .spawn(async move { prober.adjacent_images(&path) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.generation == generation && this.visible {
                    this.adjacent_images = adjacent_images;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn release_image(&mut self, cx: &mut App) {
        let Body::Image(image) = &mut self.body else {
            return;
        };
        self.generation = self.generation.wrapping_add(1);
        self.adjacent_images = [None, None];
        self.image_swipe = None;
        if let Some(Slot::Ready(image)) = image.take() {
            let image = image.image.clone();
            cx.defer(move |cx| cx.drop_image(image, None));
        }
    }

    fn release_player(&mut self) {
        self.players = PlayerStore::new(self.backend.clone());
        if let Body::Media { opened, .. } = &mut self.body {
            *opened = false;
        }
    }

    fn open_player(&mut self, cx: &mut Context<Self>) {
        let Body::Media {
            kind,
            resolved,
            opened,
        } = &mut self.body
        else {
            return;
        };
        let Some(resolved) = resolved.clone() else {
            return;
        };
        self.players = PlayerStore::new(self.backend.clone());
        self.players.lookup(&self.key, *kind);
        self.players.finish(&self.key, Ok(resolved));
        self.players.take_requests();
        *opened = true;
        self.ensure_timer(cx);
        cx.notify();
    }

    fn player_view(&self) -> Option<PlayerView> {
        match self.body {
            Body::Media { .. } => self.players.view(&self.key),
            Body::Image(_) | Body::Unsupported(_) => None,
        }
    }

    fn ensure_timer(&mut self, cx: &mut Context<Self>) {
        if self.timer_running || !self.visible {
            return;
        }
        self.timer_running = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(BUSY_POLL).await;
                let keep = this
                    .update(cx, |this, cx| {
                        let keep = this.visible && this.poll(cx);
                        if !keep {
                            this.timer_running = false;
                        }
                        keep
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        })
        .detach();
    }

    fn poll(&mut self, cx: &mut Context<Self>) -> bool {
        let poll = self.players.poll();
        let restore = match self.player_view() {
            Some(PlayerView {
                state: ViewState::Ready(snapshot),
                ..
            }) => self
                .requested_position
                .zip(snapshot.duration.filter(|duration| !duration.is_zero())),
            _ => None,
        };
        if let Some((position, duration)) = restore {
            self.requested_position = None;
            let fraction = (position.as_secs_f64() / duration.as_secs_f64()).clamp(0.0, 1.0);
            self.players
                .set_slider_value(&self.key, Slider::Progress, fraction);
        } else if self.requested_position.is_some()
            && matches!(
                self.player_view().map(|view| view.state),
                Some(ViewState::Failed(_))
            )
        {
            self.requested_position = None;
        }
        self.play_when_ready();
        if poll.repaint || !poll.relayout.is_empty() {
            cx.notify();
        }
        poll.busy || self.requested_position.is_some() || self.requested_play
    }

    pub(crate) fn start_playback(&mut self, cx: &mut Context<Self>) {
        if self.visible && self.media_kind().is_some() {
            self.requested_play = true;
            self.play_when_ready();
            self.ensure_timer(cx);
            cx.notify();
        }
    }

    fn play_when_ready(&mut self) {
        if !self.requested_play {
            return;
        }
        match self.player_view().map(|view| view.state) {
            Some(ViewState::Ready(snapshot)) if snapshot.state != PlaybackState::Loading => {
                self.requested_play = false;
                if matches!(snapshot.state, PlaybackState::Paused | PlaybackState::Ended) {
                    self.players.command(&self.key, Command::TogglePlay);
                }
            }
            Some(ViewState::Failed(_)) => self.requested_play = false,
            _ => {}
        }
    }

    fn command(&mut self, command: Command, cx: &mut Context<Self>) {
        if self.players.command(&self.key, command) {
            self.ensure_timer(cx);
            cx.notify();
        }
    }

    /// Navigation to an already open resource never inherits live playback.
    /// A requested position is applied only once a real duration is available.
    pub(crate) fn navigate_to(&mut self, position: Option<Duration>, cx: &mut Context<Self>) {
        self.requested_play = false;
        if matches!(
            self.player_view().map(|view| view.state),
            Some(ViewState::Ready(ref snapshot))
                if snapshot.state == pica_media::PlaybackState::Playing
        ) {
            self.players.command(&self.key, Command::TogglePlay);
        }
        if let Some(position) = position {
            self.requested_position = Some(position);
            if matches!(self.body, Body::Media { opened: false, .. }) && self.visible {
                self.open_player(cx);
            }
            self.ensure_timer(cx);
        }
        cx.notify();
    }

    fn retry(&mut self, cx: &mut Context<Self>) {
        self.requested_position = None;
        self.release_player();
        if self.visible {
            self.open_player(cx);
        } else {
            cx.notify();
        }
    }

    fn browse_image(&self, index: usize, cx: &mut Context<Self>) {
        if self.visible
            && let Some(path) = self.adjacent_images[index].as_ref()
        {
            cx.emit(ResourceEvent::BrowseImage(path.clone()));
        }
    }

    fn image_scroll(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let Body::Image(Some(Slot::Ready(image))) = &self.body else {
            return;
        };
        if self.image_viewport.zoomed() {
            self.image_viewport.pan(
                (image.width, image.height),
                self.image_bounds.get().size,
                event.delta.pixel_delta(px(24.0)),
            );
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if event.source != ScrollSource::Pointer || !event.delta.precise() {
            return;
        }
        match event.touch_phase {
            TouchPhase::Started => self.image_swipe = Some(ImageSwipe::default()),
            TouchPhase::Ended | TouchPhase::Cancelled => {
                self.image_swipe = None;
                return;
            }
            TouchPhase::Moved => {}
        }
        if let Some(outcome) = self
            .image_swipe
            .as_mut()
            .and_then(|swipe| swipe.update(event.delta.pixel_delta(px(1.0))))
        {
            self.image_swipe = None;
            if let Ok(index) = outcome {
                self.browse_image(index, cx);
            }
        }
    }

    fn image_pinch(&mut self, event: &PinchEvent, cx: &mut Context<Self>) {
        let Body::Image(Some(Slot::Ready(image))) = &self.body else {
            return;
        };
        if event.delta != 0.0 {
            self.image_swipe = None;
            self.image_viewport.pinch(
                (image.width, image.height),
                self.image_bounds.get(),
                event.position,
                event.delta,
            );
            cx.notify();
        }
        cx.stop_propagation();
    }

    fn image_key_down(&self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        let index = match event.keystroke.key.as_str() {
            "left" => 0,
            "right" => 1,
            _ => return,
        };
        self.browse_image(index, cx);
        cx.stop_propagation();
    }

    fn key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if event.keystroke.key == "escape" && self.drag.take().is_some() {
            self.players.cancel_scrub();
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if event.keystroke.key == "r"
            && matches!(
                self.player_view().map(|view| view.state),
                Some(ViewState::Failed(_))
            )
        {
            self.retry(cx);
            cx.stop_propagation();
            return;
        }
        let modifiers = event.keystroke.modifiers;
        let other = modifiers.control || modifiers.alt || modifiers.platform || modifiers.function;
        if let Some(command) = key_command(&event.keystroke.key, modifiers.shift, other) {
            self.command(command, cx);
            cx.stop_propagation();
        }
    }

    /// Routes an assistive-technology action through the same commands and
    /// exact slider setters as keyboard and pointer input.
    pub(crate) fn player_accessibility_action(
        &mut self,
        control: AccessibleControl,
        action: gpui::AccessibleAction,
        data: Option<&ActionData>,
        cx: &mut Context<Self>,
    ) {
        let changed = if let Some(command) = accessibility_command(control, action) {
            self.players.command(&self.key, command)
        } else if action == gpui::AccessibleAction::SetValue {
            match (accessibility_slider(control), data) {
                (Some(slider), Some(ActionData::NumericValue(value))) => {
                    self.players.set_slider_value(&self.key, slider, *value)
                }
                _ => false,
            }
        } else {
            false
        };
        if changed {
            self.ensure_timer(cx);
        }
        cx.notify();
    }

    fn rect(bounds: [f32; 4], kind: MediaKind) -> crate::canvas::Rect {
        let [_, _, width, height] = bounds;
        match kind {
            MediaKind::Audio => crate::canvas::Rect {
                x: 0.0,
                y: ((height - AUDIO_HEIGHT) / 2.0).max(0.0),
                w: width,
                h: AUDIO_HEIGHT.min(height),
            },
            _ => crate::canvas::Rect {
                x: 0.0,
                y: 0.0,
                w: width,
                h: height,
            },
        }
    }

    fn local_point(&self, position: gpui::Point<Pixels>, rect: crate::canvas::Rect) -> (f32, f32) {
        let [left, top, _, _] = self.bounds.get();
        (
            f32::from(position.x) - left - rect.x,
            f32::from(position.y) - top - rect.y,
        )
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.button != MouseButton::Left {
            return;
        }
        window.focus(&self.focus_handle.clone(), cx);
        let Some(kind) = self.media_kind() else {
            return;
        };
        let rect = Self::rect(self.bounds.get(), kind);
        let (x, y) = self.local_point(event.position, rect);
        match Controls::new(kind, rect.w, rect.h).hit(x, y) {
            Some(crate::media::Hit::Play) => self.command(Command::TogglePlay, cx),
            Some(crate::media::Hit::Mute) => self.command(Command::ToggleMute, cx),
            Some(crate::media::Hit::Progress(fraction)) => {
                self.players
                    .begin_scrub(&self.key, Slider::Progress, fraction, Instant::now());
                self.drag = Some(PlayerDrag {
                    key: self.key.clone(),
                    slider: Slider::Progress,
                });
                self.ensure_timer(cx);
            }
            Some(crate::media::Hit::Volume(fraction)) => {
                self.players
                    .begin_scrub(&self.key, Slider::Volume, fraction, Instant::now());
                self.drag = Some(PlayerDrag {
                    key: self.key.clone(),
                    slider: Slider::Volume,
                });
                self.ensure_timer(cx);
            }
            Some(crate::media::Hit::Surface) if kind == MediaKind::Video => {
                self.command(Command::TogglePlay, cx)
            }
            _ => {}
        }
        cx.stop_propagation();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.clone() else {
            return;
        };
        if !event.dragging() {
            self.mouse_up(cx);
            return;
        }
        let Some(kind) = self.media_kind() else {
            return;
        };
        let rect = Self::rect(self.bounds.get(), kind);
        let (x, _) = self.local_point(event.position, rect);
        let controls = Controls::new(kind, rect.w, rect.h);
        let fraction = match drag.slider {
            Slider::Progress => Some(controls.progress_fraction(x)),
            Slider::Volume => controls.volume_fraction(x),
        };
        if let Some(fraction) = fraction {
            self.players.scrub_move(&self.key, fraction, Instant::now());
            self.ensure_timer(cx);
            cx.notify();
        }
    }

    fn mouse_up(&mut self, cx: &mut Context<Self>) {
        if self.drag.take().is_some() {
            self.players.end_scrub(Instant::now());
            self.ensure_timer(cx);
            cx.notify();
        }
    }

    /// Test seam: one backend command through the standalone controller.
    #[doc(hidden)]
    pub fn command_for_test(&mut self, command: Command, cx: &mut Context<Self>) {
        self.command(command, cx);
    }

    /// Test seam: the latest backend snapshot.
    #[doc(hidden)]
    #[must_use]
    pub fn snapshot_for_test(&self) -> Option<PlayerSnapshot> {
        match self.player_view()?.state {
            ViewState::Ready(snapshot) => Some(snapshot),
            ViewState::Loading | ViewState::Failed(_) => None,
        }
    }

    /// Test seam: stable media failure or unsupported-resource locale key.
    #[doc(hidden)]
    #[must_use]
    pub fn status_for_test(&self) -> Option<String> {
        match &self.body {
            Body::Image(Some(Slot::Ready(_))) => None,
            Body::Image(Some(Slot::Failed(_))) => Some("resource.image_failed".to_owned()),
            Body::Image(_) => Some("resource.image_loading".to_owned()),
            Body::Unsupported(kind) => Some(unsupported_key(kind).to_owned()),
            Body::Media { .. } => match self.player_view()?.state {
                ViewState::Failed(placeholder) => Some(placeholder.key().to_owned()),
                ViewState::Loading => Some("media.loading".to_owned()),
                ViewState::Ready(_) => None,
            },
        }
    }

    /// Test seam: the decoded image while it is shown, as a weak handle that
    /// dies once the view has released its pixels.
    #[doc(hidden)]
    #[must_use]
    pub fn preview_image_for_test(&self) -> Option<std::sync::Weak<gpui::RenderImage>> {
        match &self.body {
            Body::Image(Some(Slot::Ready(image))) => Some(Arc::downgrade(&image.image)),
            _ => None,
        }
    }

    /// Test seam: whether this pane's backend player is alive.
    #[doc(hidden)]
    #[must_use]
    pub fn has_open_player_for_test(&self) -> bool {
        self.players.open_count() != 0
    }

    /// Test seam: deliver the fake backend's current snapshot and any pending
    /// restored position without waiting for wall-clock timers.
    #[doc(hidden)]
    pub fn poll_for_test(&mut self, cx: &mut Context<Self>) {
        self.poll(cx);
    }
}

impl Focusable for ResourceView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<ResourceEvent> for ResourceView {}

impl Render for ResourceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if matches!(self.body, Body::Image(_)) {
            self.set_preview_viewport(window, cx);
        }
        let theme = Theme::current(cx);
        let shell = theme.shell;
        if let Body::Image(image) = &self.body {
            let center = div()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .overflow_hidden();
            let center = center
                .id("resource-image-view")
                .on_scroll(cx.listener(|this, event, _, cx| this.image_scroll(event, cx)))
                .on_pinch(cx.listener(|this, event, _, cx| this.image_pinch(event, cx)));
            let center = match image {
                Some(Slot::Ready(image)) => {
                    let viewport = self.image_viewport;
                    let bounds = self.image_bounds.clone();
                    let image = image.clone();
                    center.child(
                        canvas(
                            move |viewport, _, _| bounds.set(viewport),
                            move |bounds, (), window, _| {
                                let image_bounds =
                                    viewport.image_bounds((image.width, image.height), bounds);
                                let _ = window.paint_image(
                                    bounds,
                                    image_bounds,
                                    Default::default(),
                                    image.image.clone(),
                                    0,
                                    false,
                                );
                            },
                        )
                        .size_full(),
                    )
                }
                Some(Slot::Failed(_)) => center.child(i18n::tr("resource.image_failed")),
                _ => center.child(i18n::tr("resource.image_loading")),
            };
            return div()
                .track_focus(&self.focus_handle)
                .size_full()
                .flex()
                .flex_col()
                .p(px(shell.panel_padding))
                .gap(px(shell.space_xs))
                .bg(theme.editor_background)
                .on_key_down(cx.listener(|this, event, _, cx| this.image_key_down(event, cx)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| window.focus(this.focus(), cx)),
                )
                .child({
                    let toolbar = div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(shell.space_xs))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .child(self.path.file_name().to_owned()),
                        );
                    if self.adjacent_images.iter().any(Option::is_some) {
                        toolbar.children(
                            ["resource.previous_image", "resource.next_image"]
                                .into_iter()
                                .enumerate()
                                .map(|(index, key)| {
                                    Button::new(key)
                                        .small()
                                        .label(i18n::tr(key))
                                        .disabled(self.adjacent_images[index].is_none())
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.browse_image(index, cx)
                                        }))
                                }),
                        )
                    } else {
                        toolbar
                    }
                })
                .child(crate::components::test_target(center));
        }
        let unsupported = match &self.body {
            Body::Unsupported(kind) => Some(unsupported_key(kind)),
            Body::Image(_) | Body::Media { .. } => None,
        };
        if let Some(key) = unsupported {
            return div()
                .track_focus(&self.focus_handle)
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(shell.space_md))
                .bg(theme.editor_background)
                .text_color(theme.text_muted)
                .on_key_down(cx.listener(|this, event, _, cx| this.key_down(event, cx)))
                .child(div().child(self.path.file_name().to_owned()))
                .child(div().child(i18n::tr(key)));
        }

        if let Some(PlayerView {
            state: ViewState::Failed(placeholder),
            ..
        }) = self.player_view()
        {
            return div()
                .track_focus(&self.focus_handle)
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(shell.space_md))
                .bg(theme.editor_background)
                .text_color(theme.text_muted)
                .on_key_down(cx.listener(|this, event, _, cx| this.key_down(event, cx)))
                .child(div().child(self.path.file_name().to_owned()))
                .child(div().child(i18n::tr(placeholder.key())))
                .child(
                    Button::new("resource-retry")
                        .label(i18n::tr("media.retry"))
                        .kind(ButtonKind::Secondary)
                        .on_click(cx.listener(|this, _, _, cx| this.retry(cx))),
                );
        }

        div()
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(theme.editor_background)
            .on_key_down(cx.listener(|this, event, _, cx| this.key_down(event, cx)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event, window, cx| this.mouse_down(event, window, cx)),
            )
            .child(ResourceCanvasElement::new(cx.entity()))
    }
}

/// The standalone player's direct-painted element. Synthetic controls and
/// window-level drag release mirror the editor canvas without sharing its CST
/// or layout state.
struct ResourceCanvasElement {
    view: Entity<ResourceView>,
    scale_factor: f32,
    accessibility_nodes: Vec<AccessibleNode>,
}

struct PreparedResource {
    player: PlayerPaint,
    bounds: Bounds<Pixels>,
}

impl ResourceCanvasElement {
    fn new(view: Entity<ResourceView>) -> Self {
        Self {
            view,
            scale_factor: 1.0,
            accessibility_nodes: Vec::new(),
        }
    }
}

impl Element for ResourceCanvasElement {
    type RequestLayoutState = ();
    type PrepaintState = PreparedResource;

    fn id(&self) -> Option<ElementId> {
        Some(("resource-canvas", self.view.entity_id()).into())
    }

    fn a11y_role(&self) -> Option<gpui::Role> {
        Some(gpui::Role::Group)
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.scale_factor = window.scale_factor();
        self.view.update(cx, |view, _| {
            view.bounds.set(bounds_array(bounds));
            view.players.begin_frame();
            let kind = view.media_kind().unwrap_or(MediaKind::Audio);
            let state = view.player_view().unwrap_or(PlayerView {
                kind,
                state: ViewState::Loading,
            });
            PreparedResource {
                player: PlayerPaint {
                    rect: ResourceView::rect(bounds_array(bounds), kind),
                    key: view.key.clone(),
                    hot: view.drag.as_ref().map(|drag| drag.slider),
                    focused: view.focus_handle.is_focused(window),
                    view: state,
                },
                bounds,
            }
        })
    }

    fn a11y_synthetic_children(
        &mut self,
        player: &mut Self::PrepaintState,
        builder: &mut gpui::A11ySubtreeBuilder,
    ) {
        self.accessibility_nodes = write_player_accessibility(
            std::slice::from_ref(&player.player),
            player.bounds.origin,
            self.scale_factor,
            builder,
        );
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        player: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        register_resource_actions(
            &self.view,
            std::mem::take(&mut self.accessibility_nodes),
            window,
        );
        let view = self.view.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
            if phase == DispatchPhase::Bubble {
                view.update(cx, |view, cx| view.mouse_move(event, cx));
            }
        });
        let view = self.view.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
            if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                view.update(cx, |view, cx| view.mouse_up(cx));
            }
        });
        let frame = self.view.read(cx).players.frame(&player.player.key);
        let theme = Theme::current(cx);
        paint_player(
            &player.player,
            frame.as_ref(),
            bounds.origin,
            &theme,
            window,
            cx,
        );
    }
}

fn bounds_array(bounds: Bounds<Pixels>) -> [f32; 4] {
    [
        f32::from(bounds.origin.x),
        f32::from(bounds.origin.y),
        f32::from(bounds.size.width),
        f32::from(bounds.size.height),
    ]
}

fn unsupported_key(kind: &UnsupportedKind) -> &'static str {
    match kind {
        UnsupportedKind::Binary(BinaryReason::InvalidUtf8) => "resource.binary_utf8",
        UnsupportedKind::Binary(BinaryReason::Nul) => "resource.binary_nul",
        UnsupportedKind::Binary(BinaryReason::TooLarge) => "resource.binary_large",
        UnsupportedKind::Missing => "media.missing",
        UnsupportedKind::Unsafe => "media.unsafe",
        UnsupportedKind::NotAFile => "resource.not_file",
        UnsupportedKind::Io => "resource.io_error",
        UnsupportedKind::Changed => "resource.changed_while_opening",
        UnsupportedKind::MediaDisabled => "settings.plugin_enable_media_preview",
    }
}
