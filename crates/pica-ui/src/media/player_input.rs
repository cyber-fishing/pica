//! Everything that happens to players outside layout and paint: probing and
//! opening on the background executor, the poll timer that feeds new frames,
//! pointer and keyboard commands, and releasing players for deleted embeds.

use std::time::{Duration, Instant};

use gpui::{
    AccessibleAction, Context, KeyDownEvent, MouseDownEvent, MouseMoveEvent, Window,
    accesskit::ActionData,
};
use pica_media::{Command, MediaKind, key_command};
use pica_workspace::{MediaProbeError, MediaProber, ResolvedMedia};

use super::ViewState;
use super::accessibility::{AccessibleControl, accessibility_command, accessibility_slider};
use super::player_geometry::{Controls, Hit};
use super::player_paint::PlayerPaint;
use super::scrub::Slider;
use super::store::MediaKey;
use crate::canvas::Rect;
use crate::editor::{DirtyFlags, EditorView};

/// Poll period while something is loading or playing (about 30 frames/s).
const BUSY_POLL: Duration = Duration::from_millis(33);

/// The island and slider a held mouse button is dragging. Its position and
/// previews live in the store; this only routes window-level moves.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PlayerDrag {
    pub key: MediaKey,
    pub slider: Slider,
}

impl EditorView {
    /// Starts the probe of every embed that layout newly met. Layout only
    /// queues; the file is read on the background executor and the backend
    /// is opened back on the main thread, never in prepaint or paint.
    pub(crate) fn spawn_players(&mut self, cx: &mut Context<Self>) {
        if !self.note_media_enabled || self.hold_media_for_test {
            return;
        }
        let requests = self.players.take_requests();
        if requests.is_empty() {
            return;
        }
        let epoch = self.note_media_epoch;
        let config = *self.model.read(cx).session().config();
        for key in requests {
            let prober = MediaProber::new(key.root().to_path_buf(), config);
            cx.spawn(async move |this, cx| {
                let work = key.clone();
                let outcome = cx
                    .background_executor()
                    .spawn(async move { prober.probe_path(work.path()) })
                    .await;
                this.update(cx, |this, cx| {
                    if this.note_media_epoch == epoch {
                        this.player_probed(key, outcome, cx);
                    }
                })
                .ok();
            })
            .detach();
        }
        self.ensure_player_timer(cx);
    }

    /// Test seam: the probes layout queued, then not started.
    #[doc(hidden)]
    #[must_use]
    pub fn take_pending_players_for_test(&self) -> Vec<MediaKey> {
        self.players.take_requests()
    }

    /// Test seam: delivers a probe outcome exactly as the background task does.
    #[doc(hidden)]
    pub fn complete_player_for_test(
        &mut self,
        key: MediaKey,
        outcome: Result<ResolvedMedia, MediaProbeError>,
        cx: &mut Context<Self>,
    ) {
        self.player_probed(key, outcome, cx);
    }

    /// Test seam: reads every player once, as one timer tick does.
    #[doc(hidden)]
    pub fn poll_players_for_test(&mut self, cx: &mut Context<Self>) {
        self.poll_players(cx);
    }

    /// Test seam: the snapshot the first visible player is drawn from.
    #[doc(hidden)]
    #[must_use]
    pub fn displayed_player_for_test(&self) -> Option<pica_media::PlayerSnapshot> {
        match &self.prepared.as_ref()?.players.first()?.view.state {
            ViewState::Ready(snapshot) => Some(snapshot.clone()),
            _ => None,
        }
    }

    /// Test seam: the visible players' stable failure statuses, in order.
    #[doc(hidden)]
    #[must_use]
    pub fn displayed_player_statuses_for_test(&self) -> Vec<Option<&'static str>> {
        self.prepared.as_ref().map_or_else(Vec::new, |frame| {
            frame
                .players
                .iter()
                .map(|player| match &player.view.state {
                    ViewState::Failed(placeholder) => Some(placeholder.key()),
                    ViewState::Loading | ViewState::Ready(_) => None,
                })
                .collect()
        })
    }

    /// Test seam: the first visible player's progress track as window
    /// `(left, right, centre_y)`.
    #[doc(hidden)]
    #[must_use]
    pub fn progress_track_for_test(&self) -> Option<(f32, f32, f32)> {
        let frame = self.prepared.as_ref()?;
        let player = frame.players.first()?;
        let controls = Controls::new(player.view.kind, player.rect.w, player.rect.h);
        let left = f32::from(frame.bounds.origin.x) + player.rect.x + controls.progress.x;
        let top = f32::from(frame.bounds.origin.y) + player.rect.y + controls.progress.y;
        Some((
            left,
            left + controls.progress.w,
            top + controls.progress.h / 2.0,
        ))
    }

    /// Test seam: how many players are open in the backend.
    #[doc(hidden)]
    #[must_use]
    pub fn open_players_for_test(&self) -> usize {
        self.players.open_count()
    }

    /// Test seam: the keys of the players in the last frame, in order.
    #[doc(hidden)]
    #[must_use]
    pub fn visible_players_for_test(&self) -> Vec<MediaKey> {
        self.prepared.as_ref().map_or_else(Vec::new, |frame| {
            frame
                .blocks
                .iter()
                .flat_map(|block| &block.layout.leaves)
                .flat_map(|leaf| &leaf.players)
                .map(|player| player.key.clone())
                .collect()
        })
    }

    /// Test seam: the window rectangle of the first visible player.
    #[doc(hidden)]
    #[must_use]
    pub fn first_player_bounds_for_test(&self) -> Option<gpui::Bounds<gpui::Pixels>> {
        let frame = self.prepared.as_ref()?;
        let player = frame.players.first()?;
        Some(gpui::Bounds::new(
            gpui::point(
                frame.bounds.origin.x + gpui::px(player.rect.x),
                frame.bounds.origin.y + gpui::px(player.rect.y),
            ),
            gpui::size(gpui::px(player.rect.w), gpui::px(player.rect.h)),
        ))
    }

    fn player_probed(
        &mut self,
        key: MediaKey,
        outcome: Result<ResolvedMedia, MediaProbeError>,
        cx: &mut Context<Self>,
    ) {
        self.players.finish(&key, outcome);
        // A player evicted over budget leaves a box with nothing behind it:
        // lay its block out again, which reopens it deliberately.
        let evicted = self.players.take_evicted();
        self.evict_waiting(|layout| {
            layout.waits_on_media(&key) || layout.media.iter().any(|dep| evicted.contains(&dep.key))
        });
        self.invalidate(DirtyFlags::LAYOUT, cx);
        self.ensure_player_timer(cx);
    }

    /// Runs the poll timer while something needs it; it stops itself when
    /// every player is idle and restarts on the next command or open.
    pub(crate) fn ensure_player_timer(&mut self, cx: &mut Context<Self>) {
        if self.player_timer_running {
            return;
        }
        self.player_timer_running = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(BUSY_POLL).await;
                let keep = this
                    .update(cx, |this, cx| {
                        let busy = this.poll_players(cx);
                        if !busy {
                            this.player_timer_running = false;
                        }
                        busy
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        })
        .detach();
    }

    /// Reads every player; `true` while another poll is needed.
    fn poll_players(&mut self, cx: &mut Context<Self>) -> bool {
        let poll = self.players.poll();
        if !poll.relayout.is_empty() {
            self.evict_waiting(|layout| poll.relayout.iter().any(|key| layout.waits_on_media(key)));
            self.invalidate(DirtyFlags::LAYOUT, cx);
        } else if poll.repaint {
            self.invalidate(DirtyFlags::PLAYERS, cx);
        }
        poll.busy
    }

    /// After a document change: finds, on the background executor, which
    /// files the document still embeds, and releases the players of the rest.
    /// The CST walk works on cheap immutable clones and never runs in prepaint
    /// or paint.
    pub(crate) fn reconcile_players(&mut self, cx: &mut Context<Self>) {
        if self.players.is_empty() {
            return;
        }
        let model = self.model.read(cx);
        let (Some(document), Some(path)) = (
            model.document(self.doc),
            model.session().document_path(self.doc),
        ) else {
            return;
        };
        let revision = document.revision();
        let (text, syntax) = (document.text().clone(), document.syntax().clone());
        let root = model.session().root().to_path_buf();
        let name = path.as_str().to_owned();
        let doc = self.doc;
        cx.spawn(async move |this, cx| {
            let keys = cx
                .background_executor()
                .spawn(async move { super::embedded_keys(&root, &name, &text, &syntax) })
                .await;
            this.update(cx, |this, cx| {
                let current = this
                    .model
                    .read(cx)
                    .document(doc)
                    .map(|document| document.revision());
                // A newer revision brings its own reconcile.
                if current == Some(revision) {
                    this.players.retain(&keys);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The visible players with what paint needs, in canvas coordinates.
    pub(crate) fn player_paints(
        &self,
        blocks: &[crate::canvas::PlacedBlock],
        content_left: f32,
        padding_top: f32,
    ) -> Vec<PlayerPaint> {
        self.players.begin_frame();
        let focused = self.players.focused();
        blocks
            .iter()
            .flat_map(|block| {
                block
                    .layout
                    .leaves
                    .iter()
                    .flat_map(|leaf| &leaf.players)
                    .map(move |player| (block, player))
            })
            .filter_map(|(block, player)| {
                let view = self.players.view(&player.key)?;
                Some(PlayerPaint {
                    rect: Rect {
                        x: content_left + player.x,
                        y: padding_top + block.top + player.y,
                        w: player.w,
                        h: player.h,
                    },
                    key: player.key.clone(),
                    hot: self.hot_slider(&player.key),
                    focused: focused.as_ref() == Some(&player.key),
                    view,
                })
            })
            .collect()
    }

    /// Cycles keyboard focus through the ready players in the visible frame.
    /// F6 uses this instead of taking Tab away from Markdown indentation.
    pub(crate) fn focus_adjacent_player(&mut self, reverse: bool, cx: &mut Context<Self>) {
        let visible: Vec<MediaKey> = self
            .prepared
            .as_ref()
            .into_iter()
            .flat_map(|frame| &frame.players)
            .filter(|player| matches!(player.view.state, ViewState::Ready(_)))
            .map(|player| player.key.clone())
            .collect();
        if visible.is_empty() {
            return;
        }
        let focused = self.players.focused();
        let current = focused
            .as_ref()
            .and_then(|key| visible.iter().position(|item| item == key));
        let next = match current {
            Some(index) if reverse => (index + visible.len() - 1) % visible.len(),
            Some(index) => (index + 1) % visible.len(),
            None if reverse => visible.len() - 1,
            None => 0,
        };
        self.players.focus(Some(visible[next].clone()));
        self.invalidate(DirtyFlags::PLAYERS, cx);
    }

    /// The slider of `key` that is hovered or being dragged.
    fn hot_slider(&self, key: &MediaKey) -> Option<Slider> {
        if let Some((dragged, slider)) = self.players.dragging() {
            return (dragged == *key).then_some(slider);
        }
        self.player_hover
            .as_ref()
            .filter(|(hovered, _)| hovered == key)
            .map(|(_, slider)| *slider)
    }

    /// The island under a window point with the point in island coordinates.
    fn player_at(&self, position: gpui::Point<gpui::Pixels>) -> Option<(usize, f32, f32)> {
        let frame = self.prepared.as_ref()?;
        let x = f32::from(position.x - frame.bounds.origin.x);
        let y = f32::from(position.y - frame.bounds.origin.y);
        frame
            .players
            .iter()
            .enumerate()
            .find_map(|(index, player)| {
                let rect = player.rect;
                let inside =
                    x >= rect.x && x < rect.x + rect.w && y >= rect.y && y < rect.y + rect.h;
                inside.then_some((index, x - rect.x, y - rect.y))
            })
    }

    fn player_key(&self, index: usize) -> Option<MediaKey> {
        self.prepared
            .as_ref()?
            .blocks
            .iter()
            .flat_map(|block| &block.layout.leaves)
            .flat_map(|leaf| &leaf.players)
            .nth(index)
            .map(|player| player.key.clone())
    }

    /// A press on a player island: focus it and act on the control under the
    /// pointer. Returns `true` when the press belonged to a player, so the
    /// editor does not move its caret.
    pub(crate) fn player_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        editor_was_focused: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((index, x, y)) = self.player_at(event.position) else {
            if self.players.focus(None) {
                self.invalidate(DirtyFlags::PLAYERS, cx);
            }
            return false;
        };
        let Some(key) = self.player_key(index) else {
            return false;
        };
        let (kind, rect) = {
            let Some(frame) = self.prepared.as_ref() else {
                return false;
            };
            let player = &frame.players[index];
            (player.view.kind, player.rect)
        };
        self.players.focus(Some(key.clone()));
        match Controls::new(kind, rect.w, rect.h).hit(x, y) {
            Some(Hit::Play) => self.run_player_command(&key, Command::TogglePlay, cx),
            // The press that merely focuses the window or the editor must not
            // start playback: only a press on an already focused editor's
            // picture toggles it. The Play button always does.
            Some(Hit::Surface) if kind == MediaKind::Video && editor_was_focused => {
                self.run_player_command(&key, Command::TogglePlay, cx);
            }
            Some(Hit::Mute) => self.run_player_command(&key, Command::ToggleMute, cx),
            Some(Hit::Progress(fraction)) => {
                self.players
                    .begin_scrub(&key, Slider::Progress, fraction, Instant::now());
                self.player_drag = Some(PlayerDrag {
                    key,
                    slider: Slider::Progress,
                });
            }
            Some(Hit::Volume(fraction)) => {
                self.players
                    .begin_scrub(&key, Slider::Volume, fraction, Instant::now());
                self.player_drag = Some(PlayerDrag {
                    key,
                    slider: Slider::Volume,
                });
            }
            Some(Hit::Surface) | None => {}
        }
        self.after_player_change(cx);
        true
    }

    /// Continues a slider drag, which keeps tracking wherever the pointer
    /// goes (the canvas registers window-level moves); `true` while one is
    /// active. Without a drag it only updates which slider is hovered.
    pub(crate) fn player_drag_move(
        &mut self,
        event: &MouseMoveEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(drag) = self.player_drag.clone() else {
            self.update_player_hover(event, cx);
            return false;
        };
        if !event.dragging() {
            // The release happened where no event reached us.
            self.player_drag_end(cx);
            return false;
        }
        let Some(frame) = self.prepared.as_ref() else {
            return true;
        };
        let Some(player) = frame.players.iter().find(|player| player.key == drag.key) else {
            return true;
        };
        let rect: Rect = player.rect;
        let controls = Controls::new(player.view.kind, rect.w, rect.h);
        let x = f32::from(event.position.x - frame.bounds.origin.x) - rect.x;
        let fraction = match drag.slider {
            Slider::Progress => Some(controls.progress_fraction(x)),
            Slider::Volume => controls.volume_fraction(x),
        };
        if let Some(fraction) = fraction {
            self.players.scrub_move(&drag.key, fraction, Instant::now());
        }
        self.after_player_change(cx);
        true
    }

    /// The button went up: one exact seek to where the drag ended.
    pub(crate) fn player_drag_end(&mut self, cx: &mut Context<Self>) {
        if self.player_drag.take().is_some() {
            self.players.end_scrub(Instant::now());
            self.after_player_change(cx);
        }
    }

    /// Tracks the slider under the pointer, for the thumb and the cursor.
    fn update_player_hover(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let hovered = self.player_at(event.position).and_then(|(index, x, y)| {
            let key = self.player_key(index)?;
            let player = self.prepared.as_ref()?.players.get(index)?;
            let rect = player.rect;
            match Controls::new(player.view.kind, rect.w, rect.h).hit(x, y)? {
                Hit::Progress(_) => Some((key, Slider::Progress)),
                Hit::Volume(_) => Some((key, Slider::Volume)),
                _ => None,
            }
        });
        if self.player_hover != hovered {
            self.player_hover = hovered;
            self.invalidate(DirtyFlags::PLAYERS, cx);
        }
    }

    /// The editor root's key-down listener: only players use it, and only
    /// while one has focus.
    pub(crate) fn on_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.player_key_down(event, cx);
    }

    /// A key while a player has focus: Space, arrows and `M` drive it.
    /// Escape returns focus to the text.
    pub(crate) fn player_key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if event.keystroke.key == "escape" && self.player_drag.take().is_some() {
            self.players.cancel_scrub();
            self.after_player_change(cx);
            cx.stop_propagation();
            return;
        }
        let Some(key) = self.players.focused() else {
            return;
        };
        let modifiers = event.keystroke.modifiers;
        if event.keystroke.key == "escape" {
            self.players.focus(None);
            self.invalidate(DirtyFlags::PLAYERS, cx);
            cx.stop_propagation();
            return;
        }
        let other = modifiers.control || modifiers.alt || modifiers.platform || modifiers.function;
        if let Some(command) = key_command(&event.keystroke.key, modifiers.shift, other) {
            self.run_player_command(&key, command, cx);
            self.after_player_change(cx);
            cx.stop_propagation();
        }
    }

    /// Arrow motion while a player has focus seeks or changes volume instead
    /// of moving the caret. `true` when the motion was taken.
    pub(crate) fn player_motion(&mut self, key: &str, shift: bool, cx: &mut Context<Self>) -> bool {
        let Some(player) = self.players.focused() else {
            return false;
        };
        let Some(command) = key_command(key, shift, false) else {
            return false;
        };
        self.run_player_command(&player, command, cx);
        self.after_player_change(cx);
        true
    }

    /// Runs the equivalent player operation for an assistive-technology action.
    pub(crate) fn player_accessibility_action(
        &mut self,
        key: &MediaKey,
        control: AccessibleControl,
        action: AccessibleAction,
        data: Option<&ActionData>,
        cx: &mut Context<Self>,
    ) {
        self.players.focus(Some(key.clone()));
        let changed = if let Some(command) = accessibility_command(control, action) {
            self.players.command(key, command)
        } else if action == AccessibleAction::SetValue {
            match (accessibility_slider(control), data) {
                (Some(slider), Some(ActionData::NumericValue(value))) => {
                    self.players.set_slider_value(key, slider, *value)
                }
                _ => false,
            }
        } else {
            false
        };
        if changed {
            self.after_player_change(cx);
        } else {
            self.invalidate(DirtyFlags::PLAYERS, cx);
        }
    }

    fn run_player_command(&mut self, key: &MediaKey, command: Command, _cx: &mut Context<Self>) {
        self.players.command(key, command);
    }

    fn after_player_change(&mut self, cx: &mut Context<Self>) {
        self.invalidate(DirtyFlags::PLAYERS, cx);
        self.ensure_player_timer(cx);
    }

    /// Test seam: presses a key as the window would while a player has focus.
    #[doc(hidden)]
    pub fn player_key_for_test(&mut self, key: &str, shift: bool, cx: &mut Context<Self>) -> bool {
        self.player_motion(key, shift, cx)
    }
}
