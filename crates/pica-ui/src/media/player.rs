//! The state of embedded players (ADR 0004): one entry per embedded file,
//! independent of layout, so editing, scrolling, theme changes and splits
//! never restart playback. Layout reads a cheap [`PlayerView`]; the backend,
//! file probing and frame polling happen outside prepaint and paint.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Instant;

use gpui::{App, Global};
use pica_media::{
    Command, MediaBackend, MediaKind, MediaPlayer, MediaSource, NullBackend, OpenError,
    PlaybackState, PlayerSnapshot, VideoFrame, fraction_of, position_at, step_position,
    step_volume,
};
use pica_workspace::{MediaProbeError, ResolvedMedia};

use super::scrub::{Scrub, Slider};
use super::store::{Fingerprint, MediaKey};

/// The most players one view keeps open; beyond it the least recently shown
/// player that is not playing is released.
const MAX_PLAYERS: usize = 8;

/// Which backend plays media. Installed once by the application; a view
/// without one has the platform-less [`NullBackend`].
#[derive(Clone)]
pub struct PlaybackBackend(pub Rc<dyn MediaBackend>);

impl Global for PlaybackBackend {}

/// Installs `backend` as the application's media backend.
pub fn install_backend(backend: Rc<dyn MediaBackend>, cx: &mut App) {
    cx.set_global(PlaybackBackend(backend));
}

/// Installs the platform's backend: AVFoundation on macOS. Elsewhere nothing
/// is installed and every player island shows the platform placeholder.
pub(crate) fn install_default_backend(cx: &mut App) {
    #[cfg(target_os = "macos")]
    install_backend(Rc::new(pica_media_avf::AvfBackend), cx);
    #[cfg(not(target_os = "macos"))]
    let _ = cx;
}

pub(crate) fn backend_of(cx: &App) -> Rc<dyn MediaBackend> {
    match cx.try_global::<PlaybackBackend>() {
        Some(global) => Rc::clone(&global.0),
        None => Rc::new(NullBackend),
    }
}

/// Why a player island shows a status instead of controls.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Placeholder {
    /// The file does not exist.
    Missing,
    /// The path is outside the workspace, hidden or ignored.
    Unsafe,
    /// The content is not a recognised image, audio or video.
    Unrecognised,
    /// Recognised but the backend cannot decode it.
    Unsupported,
    /// This platform has no backend.
    PlatformNotSupported,
    /// Opening failed or the file is damaged.
    Corrupt,
}

impl Placeholder {
    /// The locale key of the status text.
    pub(crate) fn key(&self) -> &'static str {
        match self {
            Self::Missing => "media.missing",
            Self::Unsafe => "media.unsafe",
            Self::Unrecognised => "media.unrecognised",
            Self::Unsupported => "media.unsupported",
            Self::PlatformNotSupported => "media.platform",
            Self::Corrupt => "media.corrupt",
        }
    }

    fn of(error: &MediaProbeError) -> Self {
        match error {
            MediaProbeError::Missing => Self::Missing,
            MediaProbeError::Unsafe => Self::Unsafe,
            MediaProbeError::NotAFile | MediaProbeError::Unrecognised => Self::Unrecognised,
            MediaProbeError::Io(_) => Self::Corrupt,
        }
    }

    fn of_open(error: &OpenError) -> Self {
        match error {
            OpenError::PlatformNotSupported => Self::PlatformNotSupported,
            OpenError::Unsupported(_) => Self::Unsupported,
            OpenError::Corrupt(_) => Self::Corrupt,
        }
    }
}

/// What layout and paint know about one player.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PlayerView {
    /// Audio or video.
    pub kind: MediaKind,
    /// How far the player is.
    pub state: ViewState,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ViewState {
    /// Being probed and opened.
    Loading,
    /// Open; the snapshot is the latest poll.
    Ready(PlayerSnapshot),
    /// A stable status instead of controls.
    Failed(Placeholder),
}

impl PlayerView {
    /// Whether a layout made now would change once the player settles: the
    /// size of a video is not known until it is ready.
    pub(crate) fn pending(&self) -> bool {
        match &self.state {
            ViewState::Loading => true,
            ViewState::Ready(snapshot) => {
                self.kind == MediaKind::Video && snapshot.video_size.is_none()
            }
            ViewState::Failed(_) => false,
        }
    }

    /// The natural video size, when known.
    pub(crate) fn video_size(&self) -> Option<(u32, u32)> {
        match &self.state {
            ViewState::Ready(snapshot) => snapshot.video_size,
            _ => None,
        }
    }
}

struct Live {
    player: Box<dyn MediaPlayer>,
    snapshot: PlayerSnapshot,
    frame: Option<VideoFrame>,
}

enum Phase {
    Probing,
    Ready(Live),
    Failed(Placeholder),
}

struct Entry {
    kind: MediaKind,
    /// The file version the phase belongs to; `None` while probing.
    fingerprint: Option<Option<Fingerprint>>,
    phase: Phase,
    /// The store clock when layout or paint last showed this player.
    used: Cell<u64>,
    /// Opened but not yet shown: a player nobody has seen is never evicted.
    fresh: Cell<bool>,
}

/// What one poll of the open players found.
#[derive(Default)]
pub(crate) struct Poll {
    /// A snapshot or frame changed: repaint.
    pub repaint: bool,
    /// Players whose size became known: their blocks change height.
    pub relayout: Vec<MediaKey>,
    /// Something is loading or playing, so polling should stay fast.
    pub busy: bool,
}

/// Every player a view has opened.
pub(crate) struct PlayerStore {
    backend: Rc<dyn MediaBackend>,
    entries: RefCell<HashMap<MediaKey, Entry>>,
    requests: RefCell<Vec<MediaKey>>,
    focused: RefCell<Option<MediaKey>>,
    clock: Cell<u64>,
    /// The clock when the current frame started: players shown since are in
    /// view and are never evicted.
    frame_floor: Cell<u64>,
    /// Players dropped over budget, whose blocks must be laid out again.
    evicted: RefCell<Vec<MediaKey>>,
    /// Polls left after a command, so a frame that arrives a little late (a
    /// seek while paused) is still picked up.
    settle: Cell<u8>,
    /// The slider drag in progress, or just released and still shown.
    scrub: RefCell<Option<(MediaKey, Scrub)>>,
}

/// Polls (about 30 ms each) that follow a command or a newly opened player.
const SETTLE_POLLS: u8 = 12;

impl PlayerStore {
    pub(crate) fn new(backend: Rc<dyn MediaBackend>) -> Self {
        Self {
            backend,
            entries: RefCell::new(HashMap::new()),
            requests: RefCell::new(Vec::new()),
            focused: RefCell::new(None),
            clock: Cell::new(0),
            frame_floor: Cell::new(0),
            evicted: RefCell::new(Vec::new()),
            settle: Cell::new(0),
            scrub: RefCell::new(None),
        }
    }

    /// Looks up the player for `key`, queueing one probe-and-open for a new or
    /// replaced file. Freshness is one `stat`; a changed file releases the old
    /// player first.
    pub(crate) fn lookup(&self, key: &MediaKey, kind: MediaKind) -> PlayerView {
        self.clock.set(self.clock.get() + 1);
        let used = self.clock.get();
        let mut entries = self.entries.borrow_mut();
        let stale = entries.get(key).is_some_and(|entry| {
            entry
                .fingerprint
                .is_some_and(|version| version != Fingerprint::of(key.path()))
        });
        if stale {
            entries.remove(key);
        }
        let entry = entries.entry(key.clone()).or_insert_with(|| {
            self.requests.borrow_mut().push(key.clone());
            Entry {
                kind,
                fingerprint: None,
                phase: Phase::Probing,
                used: Cell::new(used),
                fresh: Cell::new(true),
            }
        });
        entry.used.set(used);
        PlayerView {
            kind: entry.kind,
            state: view_state(&entry.phase),
        }
    }

    /// The current view of `key`, marking it as shown so it is not evicted;
    /// used when preparing a frame to paint.
    pub(crate) fn view(&self, key: &MediaKey) -> Option<PlayerView> {
        let entries = self.entries.borrow();
        let entry = entries.get(key)?;
        self.clock.set(self.clock.get() + 1);
        entry.used.set(self.clock.get());
        entry.fresh.set(false);
        let mut state = view_state(&entry.phase);
        if let ViewState::Ready(snapshot) = &mut state
            && let Some((scrubbed, scrub)) = &*self.scrub.borrow()
            && scrubbed == key
            && scrub.shows_target(Instant::now(), slider_fraction(scrub.slider, snapshot))
        {
            // While dragging (and until the player catches up) the bar shows
            // the drag position, never the polled one.
            match scrub.slider {
                Slider::Progress => {
                    snapshot.position = position_at(scrub.target, snapshot.duration)
                }
                Slider::Volume => {
                    snapshot.volume = scrub.target;
                    snapshot.muted = false;
                }
            }
        }
        Some(PlayerView {
            kind: entry.kind,
            state,
        })
    }

    /// Starts a frame: players shown from now on are protected from eviction.
    pub(crate) fn begin_frame(&self) {
        self.frame_floor.set(self.clock.get());
    }

    /// Takes the keys of players evicted since the last call.
    pub(crate) fn take_evicted(&self) -> Vec<MediaKey> {
        std::mem::take(&mut *self.evicted.borrow_mut())
    }

    /// Takes the probes requested since the last call.
    pub(crate) fn take_requests(&self) -> Vec<MediaKey> {
        std::mem::take(&mut *self.requests.borrow_mut())
    }

    /// Completes a probe: opens the player on success, otherwise records the
    /// stable status.
    pub(crate) fn finish(&self, key: &MediaKey, outcome: Result<ResolvedMedia, MediaProbeError>) {
        let fingerprint = Some(Fingerprint::of(key.path()));
        let phase = match outcome {
            Err(error) => Phase::Failed(Placeholder::of(&error)),
            Ok(resolved) if resolved.probe.kind == MediaKind::Image => {
                Phase::Failed(Placeholder::Unrecognised)
            }
            Ok(resolved) => {
                let source = MediaSource {
                    path: resolved.real,
                    probe: resolved.probe,
                };
                match self.backend.open(&source) {
                    Ok(mut player) => {
                        let snapshot = player.snapshot();
                        Phase::Ready(Live {
                            player,
                            snapshot,
                            frame: None,
                        })
                    }
                    Err(error) => Phase::Failed(Placeholder::of_open(&error)),
                }
            }
        };
        let mut entries = self.entries.borrow_mut();
        if let Some(entry) = entries.get_mut(key) {
            entry.fingerprint = fingerprint;
            entry.phase = phase;
        }
        self.release_over_budget(&mut entries);
        self.settle.set(SETTLE_POLLS);
    }

    /// Reads every open player once. Called from a timer, never from paint.
    pub(crate) fn poll(&self) -> Poll {
        let mut poll = Poll::default();
        if self.settle.get() > 0 {
            self.settle.set(self.settle.get() - 1);
            poll.busy = true;
        }
        for (key, entry) in self.entries.borrow_mut().iter_mut() {
            match &mut entry.phase {
                Phase::Probing => poll.busy = true,
                Phase::Failed(_) => {}
                Phase::Ready(live) => {
                    let snapshot = live.player.snapshot();
                    if let PlaybackState::Failed(error) = &snapshot.state {
                        entry.phase = Phase::Failed(Placeholder::of_open(error));
                        poll.repaint = true;
                        continue;
                    }
                    let frame = live.player.take_frame();
                    if live.snapshot.video_size != snapshot.video_size {
                        poll.relayout.push(key.clone());
                    }
                    poll.repaint |= frame.is_some() || live.snapshot != snapshot;
                    poll.busy |= matches!(
                        snapshot.state,
                        PlaybackState::Playing | PlaybackState::Loading
                    );
                    if frame.is_some() {
                        live.frame = frame;
                    }
                    live.snapshot = snapshot;
                }
            }
        }
        self.expire_scrub(&mut poll);
        poll
    }

    /// Ends the hold of a released drag once the player caught up (or the
    /// hold timed out); while it lasts, polling stays fast.
    fn expire_scrub(&self, poll: &mut Poll) {
        let mut scrub = self.scrub.borrow_mut();
        let Some((key, active)) = &*scrub else {
            return;
        };
        if active.is_dragging() {
            return;
        }
        let reported = match self.entries.borrow().get(key).map(|entry| &entry.phase) {
            Some(Phase::Ready(live)) => slider_fraction(active.slider, &live.snapshot),
            _ => active.target,
        };
        if active.shows_target(Instant::now(), reported) {
            poll.busy = true;
        } else {
            *scrub = None;
            poll.repaint = true;
        }
    }

    /// The newest video frame of an open player.
    pub(crate) fn frame(&self, key: &MediaKey) -> Option<VideoFrame> {
        match &self.entries.borrow().get(key)?.phase {
            Phase::Ready(live) => live.frame.clone(),
            _ => None,
        }
    }

    /// Performs `command` on an open player. `true` when something changed.
    pub(crate) fn command(&self, key: &MediaKey, command: Command) -> bool {
        self.settle.set(SETTLE_POLLS);
        self.with_live(key, |live| {
            let snapshot = &live.snapshot;
            match command {
                Command::TogglePlay => {
                    if snapshot.state == PlaybackState::Playing {
                        live.player.pause();
                    } else {
                        live.player.play();
                    }
                }
                Command::SeekBy(seconds) => {
                    live.player
                        .seek(step_position(snapshot.position, seconds, snapshot.duration))
                }
                Command::VolumeBy(delta) => {
                    live.player.set_volume(step_volume(snapshot.volume, delta));
                    live.player.set_muted(false);
                }
                Command::ToggleMute => live.player.set_muted(!snapshot.muted),
            }
            live.snapshot = live.player.snapshot();
        })
    }

    /// Starts dragging `slider` at `target`: the press jumps there with a
    /// preview seek (or sets the volume).
    pub(crate) fn begin_scrub(&self, key: &MediaKey, slider: Slider, target: f32, now: Instant) {
        let Some(origin) = self.slider_value(key, slider) else {
            return;
        };
        *self.scrub.borrow_mut() = Some((key.clone(), Scrub::new(slider, target, origin, now)));
        self.apply_slider(key, slider, target, false);
    }

    /// The pointer moved: seeks are throttled previews, the volume is live.
    pub(crate) fn scrub_move(&self, key: &MediaKey, fraction: f32, now: Instant) {
        let step = match &mut *self.scrub.borrow_mut() {
            Some((scrubbed, scrub)) if scrubbed == key && scrub.is_dragging() => {
                let due = scrub.moved(fraction, now);
                Some((scrub.slider, scrub.target, due))
            }
            _ => None,
        };
        if let Some((slider, target, due)) = step
            && (due || slider == Slider::Volume)
        {
            self.apply_slider(key, slider, target, false);
        }
    }

    /// The button was released: one exact seek to the target, which stays
    /// shown until the player reports it.
    pub(crate) fn end_scrub(&self, now: Instant) {
        let released = match &mut *self.scrub.borrow_mut() {
            Some((key, scrub)) if scrub.is_dragging() => {
                scrub.release(now);
                Some((key.clone(), scrub.slider, scrub.target))
            }
            _ => None,
        };
        if let Some((key, slider, target)) = released {
            self.apply_slider(&key, slider, target, true);
            self.settle.set(SETTLE_POLLS);
        }
    }

    /// Esc: back to where the drag started, with no hold.
    pub(crate) fn cancel_scrub(&self) -> bool {
        let Some((key, scrub)) = self.scrub.borrow_mut().take() else {
            return false;
        };
        self.apply_slider(&key, scrub.slider, scrub.origin, true);
        true
    }

    /// The slider being dragged with the button still down.
    pub(crate) fn dragging(&self) -> Option<(MediaKey, Slider)> {
        match &*self.scrub.borrow() {
            Some((key, scrub)) if scrub.is_dragging() => Some((key.clone(), scrub.slider)),
            _ => None,
        }
    }

    fn slider_value(&self, key: &MediaKey, slider: Slider) -> Option<f32> {
        match &self.entries.borrow().get(key)?.phase {
            Phase::Ready(live) => Some(slider_fraction(slider, &live.snapshot)),
            _ => None,
        }
    }

    /// Applies an absolute value delivered by an accessibility slider action.
    pub(crate) fn set_slider_value(&self, key: &MediaKey, slider: Slider, value: f64) -> bool {
        if !value.is_finite() {
            return false;
        }
        self.apply_slider(key, slider, value.clamp(0.0, 1.0) as f32, true)
    }

    fn apply_slider(&self, key: &MediaKey, slider: Slider, fraction: f32, exact: bool) -> bool {
        self.settle.set(SETTLE_POLLS);
        self.with_live(key, |live| {
            match slider {
                Slider::Progress => {
                    let position = position_at(fraction, live.snapshot.duration);
                    if exact {
                        live.player.seek_exact(position);
                    } else {
                        live.player.seek(position);
                    }
                }
                Slider::Volume => {
                    live.player.set_volume(step_volume(fraction, 0.0));
                    live.player.set_muted(false);
                }
            }
            live.snapshot = live.player.snapshot();
        })
    }

    fn with_live(&self, key: &MediaKey, act: impl FnOnce(&mut Live)) -> bool {
        match self.entries.borrow_mut().get_mut(key).map(|e| &mut e.phase) {
            Some(Phase::Ready(live)) => {
                act(live);
                true
            }
            _ => false,
        }
    }

    /// Forgets (and so releases) every player whose file is no longer embedded
    /// in the document.
    pub(crate) fn retain(&self, embedded: &HashSet<MediaKey>) {
        let mut focused = self.focused.borrow_mut();
        self.entries
            .borrow_mut()
            .retain(|key, _| embedded.contains(key));
        if focused.as_ref().is_some_and(|key| !embedded.contains(key)) {
            *focused = None;
        }
    }

    /// Whether any player entry exists.
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.borrow().is_empty()
    }

    /// The number of open (released-on-drop) players.
    pub(crate) fn open_count(&self) -> usize {
        self.entries
            .borrow()
            .values()
            .filter(|entry| matches!(entry.phase, Phase::Ready(_)))
            .count()
    }

    /// The player that keyboard commands go to.
    pub(crate) fn focused(&self) -> Option<MediaKey> {
        self.focused.borrow().clone()
    }

    /// Moves keyboard focus to `key` (or away from every player).
    pub(crate) fn focus(&self, key: Option<MediaKey>) -> bool {
        self.focused.replace(key.clone()) != key
    }

    /// Releases the least recently shown idle players above the budget. A
    /// player shown in the current frame is never evicted, so more visible
    /// players than the budget stay open rather than churning.
    fn release_over_budget(&self, entries: &mut HashMap<MediaKey, Entry>) {
        while entries
            .values()
            .filter(|entry| matches!(entry.phase, Phase::Ready(_)))
            .count()
            > MAX_PLAYERS
        {
            let floor = self.frame_floor.get();
            let idle = entries
                .iter()
                .filter(|(_, entry)| {
                    !entry.fresh.get()
                        && entry.used.get() <= floor
                        && matches!(&entry.phase, Phase::Ready(live)
                            if live.snapshot.state != PlaybackState::Playing)
                })
                .min_by_key(|(_, entry)| entry.used.get())
                .map(|(key, _)| key.clone());
            let Some(key) = idle else {
                break;
            };
            entries.remove(&key);
            self.evicted.borrow_mut().push(key);
        }
    }
}

fn view_state(phase: &Phase) -> ViewState {
    match phase {
        Phase::Probing => ViewState::Loading,
        Phase::Ready(live) => ViewState::Ready(live.snapshot.clone()),
        Phase::Failed(placeholder) => ViewState::Failed(placeholder.clone()),
    }
}

/// A slider's value in `0.0..=1.0` as the snapshot reports it.
fn slider_fraction(slider: Slider, snapshot: &PlayerSnapshot) -> f32 {
    match slider {
        Slider::Progress => fraction_of(snapshot.position, snapshot.duration),
        Slider::Volume => {
            if snapshot.muted {
                0.0
            } else {
                snapshot.volume
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use pica_media::{Container, MediaProbe, fake::FakeBackend};

    use super::*;

    #[test]
    fn accessibility_sliders_validate_clamp_and_apply_exact_values() {
        let dir = tempfile::tempdir().expect("workspace");
        let path = dir.path().join("a.wav");
        std::fs::write(&path, b"audio").expect("media");
        let key = MediaKey::new(dir.path(), path.clone());
        let backend = FakeBackend::new();
        let store = PlayerStore::new(Rc::new(backend.clone()));
        store.lookup(&key, MediaKind::Audio);
        store.finish(
            &key,
            Ok(ResolvedMedia {
                real: path,
                probe: MediaProbe {
                    kind: MediaKind::Audio,
                    container: Container::Wav,
                    codecs: Vec::new(),
                },
            }),
        );

        assert!(store.set_slider_value(&key, Slider::Progress, 0.25));
        assert_eq!(backend.position(0), Some(Duration::from_secs(15)));
        assert_eq!(backend.commands(0), ["seek_exact"]);

        assert!(!store.set_slider_value(&key, Slider::Progress, f64::NAN));
        assert!(!store.set_slider_value(&key, Slider::Volume, f64::INFINITY));
        assert_eq!(
            backend.commands(0),
            ["seek_exact"],
            "invalid input is inert"
        );

        store.command(&key, Command::ToggleMute);
        assert!(store.set_slider_value(&key, Slider::Volume, 2.0));
        let Some(PlayerView {
            state: ViewState::Ready(snapshot),
            ..
        }) = store.view(&key)
        else {
            panic!("player stays ready");
        };
        assert_eq!(snapshot.volume, 1.0, "volume is clamped");
        assert!(!snapshot.muted, "setting volume unmutes");

        let missing = MediaKey::new(dir.path(), dir.path().join("missing.wav"));
        assert!(!store.set_slider_value(&missing, Slider::Progress, 0.5));
    }
}
