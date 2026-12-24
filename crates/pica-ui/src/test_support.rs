//! Shared headless test harness, runtime helpers, and binary/Markdown fixtures for `pica-ui`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::ops::{Deref, DerefMut, Range};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use pica_buffer::{BufferOffset, Selection};
use pica_editor::ProjectionPolicy;
use pica_settings::{AutoSaveMode, Settings, ThemeSetting};
use pica_workspace::{DocumentId, WorkspaceConfig, WorkspaceSession};
use rune::{ElementInfo, Env, Ime, Key, KeyEvent, Mods, Runtime, Tx};
use tempfile::TempDir;

use crate::state::{MAIN_WINDOW_KEY, WindowHost, WindowState, WorkbenchRead as _, WorkbenchState};

pub(crate) const FRAME_DT: f64 = 1.0 / 60.0;

// ---------------------------------------------------------------------------
// Key & modifier helpers
// ---------------------------------------------------------------------------

pub(crate) fn primary_mods() -> Mods {
    let mac = cfg!(any(target_os = "macos", target_os = "ios"));
    Mods {
        cmd: true,
        ctrl: !mac,
        ..Mods::default()
    }
}

pub(crate) fn platform_primary_mods() -> Mods {
    let mac = cfg!(any(target_os = "macos", target_os = "ios"));
    Mods {
        cmd: mac,
        ctrl: !mac,
        ..Mods::default()
    }
}

pub(crate) fn cmd_key(c: char) -> KeyEvent {
    KeyEvent {
        key: Key::Command(c),
        mods: primary_mods(),
    }
}

pub(crate) fn cmd_shift_key(c: char) -> KeyEvent {
    KeyEvent {
        key: Key::Command(c),
        mods: Mods {
            shift: true,
            ..primary_mods()
        },
    }
}

pub(crate) fn shortcut_shift_key(c: char) -> KeyEvent {
    KeyEvent {
        key: Key::Command(c),
        mods: Mods {
            shift: true,
            ..platform_primary_mods()
        },
    }
}

pub(crate) fn shift_key(key: Key) -> KeyEvent {
    KeyEvent {
        key,
        mods: Mods {
            shift: true,
            ..Mods::default()
        },
    }
}

// ---------------------------------------------------------------------------
// Generic polling & element queries
// ---------------------------------------------------------------------------

/// Polls `pred` every `poll_ms` until it returns `true` or panics after `timeout_secs`.
#[track_caller]
pub(crate) fn wait_until(
    timeout_secs: u64,
    poll_ms: u64,
    label: &str,
    mut pred: impl FnMut() -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    while !pred() {
        assert!(
            Instant::now() < deadline,
            "timed out after {timeout_secs}s waiting for {label}"
        );
        thread::sleep(Duration::from_millis(poll_ms));
    }
}

pub(crate) fn element_matches_key(el: &ElementInfo, key: &str) -> bool {
    if el.exiting || key.is_empty() {
        return false;
    }
    if el.key.as_deref() == Some(key) {
        return true;
    }
    if !key.contains('/') {
        return false;
    }
    if el.path == key
        || el
            .path
            .strip_suffix(key)
            .is_some_and(|head| head.ends_with('/'))
    {
        return true;
    }
    // Match Rune's `keyed_suffix_matches`: skip unkeyed `#<digits>` segments.
    let mut rest = key;
    for seg in el.path.rsplit('/') {
        let unkeyed = seg
            .strip_prefix('#')
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        if unkeyed || seg.is_empty() {
            continue;
        }
        let Some(head) = rest.strip_suffix(seg) else {
            return false;
        };
        if head.is_empty() {
            return true;
        }
        let Some(head) = head.strip_suffix('/') else {
            return false;
        };
        rest = head;
    }
    false
}

pub(crate) fn has_live_key<S: 'static>(rt: &Runtime<S>, key: &str) -> bool {
    rt.elements().iter().any(|el| element_matches_key(el, key))
}

#[track_caller]
pub(crate) fn live_element<S: 'static>(rt: &Runtime<S>, key: &str) -> ElementInfo {
    rt.elements()
        .into_iter()
        .find(|el| element_matches_key(el, key))
        .unwrap_or_else(|| panic!("missing live element {key:?}"))
}

// ---------------------------------------------------------------------------
// Workspace & plugin helpers
// ---------------------------------------------------------------------------

pub(crate) fn write_workspace_file(root: &Path, relative: &str, bytes: impl AsRef<[u8]>) {
    let full = root.join(relative);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(full, bytes).unwrap();
}

pub(crate) fn open_workspace_session(files: &[(&str, &str)]) -> (TempDir, WorkspaceSession) {
    let temp = tempfile::tempdir().unwrap();
    for (rel, body) in files {
        write_workspace_file(temp.path(), rel, body);
    }
    let session = WorkspaceSession::open(temp.path(), WorkspaceConfig::default()).unwrap();
    (temp, session)
}

pub(crate) fn enable_all_plugins(state: &mut WorkbenchState) {
    let all = pica_workbench::plugins::all_plugins_enabled();
    let (applied, transition) = {
        let w = state.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        for plugin in pica_workbench::plugins::OFFICIAL_PLUGINS {
            w.settings_panel
                .set_plugin_enabled(plugin.id, all.enabled(plugin.id));
        }
        assert!(w.settings_panel.save());
        (
            w.settings_panel.applied_settings(),
            w.settings_panel.take_plugin_transition(),
        )
    };
    if let Some(transition) = transition {
        state.app.islands.apply_plugin_transition(&transition);
        state.app.github.set_site_publishing_enabled(
            applied
                .plugins
                .enabled(pica_workbench::plugins::ids::SITE_PUBLISHING),
        );
        state.app.github.set_github_manager_enabled(
            applied
                .plugins
                .enabled(pica_workbench::plugins::ids::GITHUB_MANAGER),
        );
        for w in state.windows.values_mut() {
            w.sub
                .apply_plugin_transition(&transition, &applied, &mut state.workspace);
        }
    }
}

// ---------------------------------------------------------------------------
// Fluent TestWorkbench builder
// ---------------------------------------------------------------------------

type SettingsHook = Box<dyn FnOnce(&mut Settings)>;

pub(crate) struct TestWorkbench {
    temp: TempDir,
    root: PathBuf,
    unwatched: bool,
    settings_path: Option<PathBuf>,
    enable_plugins: bool,
    plugin_ids: Vec<&'static str>,
    auto_save: Option<AutoSaveMode>,
    settings_hooks: Vec<SettingsHook>,
    open_docs: Vec<String>,
    projection: Option<ProjectionPolicy>,
}

impl TestWorkbench {
    pub(crate) fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        fs::create_dir(&root).unwrap();
        Self {
            temp,
            root,
            unwatched: false,
            settings_path: None,
            enable_plugins: false,
            plugin_ids: Vec::new(),
            auto_save: None,
            settings_hooks: Vec::new(),
            open_docs: Vec::new(),
            projection: None,
        }
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn with_file(self, relative: &str, content: impl AsRef<[u8]>) -> Self {
        write_workspace_file(&self.root, relative, content);
        self
    }

    pub(crate) fn with_files(self, files: &[(&str, &str)]) -> Self {
        for (rel, content) in files {
            write_workspace_file(&self.root, rel, content);
        }
        self
    }

    pub(crate) fn with_binary_files(self, files: &[(&str, &[u8])]) -> Self {
        for (rel, bytes) in files {
            write_workspace_file(&self.root, rel, bytes);
        }
        self
    }

    pub(crate) fn with_dir(self, relative: &str) -> Self {
        fs::create_dir_all(self.root.join(relative)).unwrap();
        self
    }

    pub(crate) fn unwatched(mut self) -> Self {
        self.unwatched = true;
        self
    }

    pub(crate) fn with_settings_path(mut self, path: PathBuf) -> Self {
        self.settings_path = Some(path);
        self
    }

    pub(crate) fn enable_all_plugins(mut self) -> Self {
        self.enable_plugins = true;
        self
    }

    pub(crate) fn enable_plugin(mut self, id: &'static str) -> Self {
        self.plugin_ids.push(id);
        self
    }

    pub(crate) fn auto_save(mut self, mode: AutoSaveMode) -> Self {
        self.auto_save = Some(mode);
        self
    }

    pub(crate) fn with_settings(mut self, f: impl FnOnce(&mut Settings) + 'static) -> Self {
        self.settings_hooks.push(Box::new(f));
        self
    }

    pub(crate) fn open_markdown(mut self, relative: &str) -> Self {
        self.open_docs.push(relative.to_owned());
        self
    }

    pub(crate) fn projection(mut self, policy: ProjectionPolicy) -> Self {
        self.projection = Some(policy);
        self
    }

    pub(crate) fn live(self) -> Self {
        self.projection(ProjectionPolicy::LiveWysiwyg)
    }

    pub(crate) fn source(self) -> Self {
        self.projection(ProjectionPolicy::RawSource)
    }

    pub(crate) fn reading(self) -> Self {
        self.projection(ProjectionPolicy::Reading)
    }

    pub(crate) fn into_state_and_ids(self) -> (TempDir, WorkbenchState, Vec<DocumentId>) {
        let mut state = if let Some(path) = self.settings_path {
            let session = crate::settings::session_at(&path);
            WorkbenchState::open_with_settings_for_tests(&self.root, session).unwrap()
        } else if self.unwatched {
            WorkbenchState::open_unwatched_for_tests(&self.root).unwrap()
        } else {
            WorkbenchState::open_for_tests(&self.root).unwrap()
        };

        if self.enable_plugins {
            enable_all_plugins(&mut state);
        }

        if !self.plugin_ids.is_empty()
            || self.auto_save.is_some()
            || !self.settings_hooks.is_empty()
        {
            apply_workbench_settings(
                &mut state,
                self.plugin_ids,
                self.auto_save,
                self.settings_hooks,
            );
        }

        let ids: Vec<DocumentId> = self
            .open_docs
            .iter()
            .map(|rel| state.open_markdown(rel).unwrap())
            .collect();

        if let Some(policy) = self.projection {
            let _ = state.route(MAIN_WINDOW_KEY, |w| {
                w.set_projection(policy);
            });
        }

        (self.temp, state, ids)
    }

    pub(crate) fn into_state(self) -> (TempDir, WorkbenchState) {
        let (temp, state, _) = self.into_state_and_ids();
        (temp, state)
    }

    pub(crate) fn boot(self, size: (f32, f32), dark: bool) -> TestRuntime {
        let (temp, state, _) = self.into_state_and_ids();
        TestRuntime::boot_app(Some(temp), state, size, dark, false)
    }

    pub(crate) fn boot_strict(self, size: (f32, f32), dark: bool) -> TestRuntime {
        let (temp, state, _) = self.into_state_and_ids();
        TestRuntime::boot_app(Some(temp), state, size, dark, true)
    }

    pub(crate) fn boot_view(self, size: (f32, f32), dark: bool) -> TestRuntime {
        let (temp, state, _) = self.into_state_and_ids();
        let mut rt = Box::new(Runtime::new(
            state,
            crate::view::view,
            size,
            Env::new(dark, 1.0),
        ));
        rt.frame(0.0);
        TestRuntime {
            _temp: Some(temp),
            rt,
        }
    }

    pub(crate) fn boot_ime_app(self, size: (f32, f32), dark: bool) -> TestRuntime {
        let (temp, state, _) = self.into_state_and_ids();
        TestRuntime::boot_ime_app_from(Some(temp), state, size, dark)
    }

    /// Boots the isolated `--components` design system gallery in a strict headless Rune runtime.
    pub(crate) fn component_gallery(
        size: (f32, f32),
        dark: bool,
    ) -> Runtime<crate::component_gallery::ComponentGalleryState> {
        let mut rt =
            crate::component_gallery::gallery_app().headless_runtime(size, Env::new(dark, 1.0));
        rt.set_paint_keep_strict(true);
        rt.set_strict_keys(true);
        rt.enable_key_warnings();
        rt.frame(0.0);
        rt.frame(FRAME_DT);
        rt
    }
}

#[inline(never)]
fn apply_workbench_settings(
    state: &mut WorkbenchState,
    plugin_ids: Vec<&'static str>,
    auto_save: Option<AutoSaveMode>,
    settings_hooks: Vec<SettingsHook>,
) {
    let mut pending_styles = None;
    let (applied, transition) = {
        let w = state.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        for id in plugin_ids {
            w.settings_panel.set_plugin_enabled(id, true);
        }
        if let Some(mode) = auto_save {
            w.settings_panel.set_auto_save_mode(mode);
        }
        if !settings_hooks.is_empty() {
            let before = w.settings_panel.draft().clone();
            let mut custom = before.clone();
            for hook in settings_hooks {
                hook(&mut custom);
            }
            if custom.appearance.theme != before.appearance.theme {
                w.settings_panel.set_theme(custom.appearance.theme);
            }
            if custom.appearance.accent != before.appearance.accent {
                w.settings_panel.set_accent(custom.appearance.accent);
            }
            if custom.general.language != before.general.language {
                w.settings_panel.set_language(custom.general.language);
            }
            if custom.files.auto_save != before.files.auto_save {
                w.settings_panel.set_auto_save_mode(custom.files.auto_save);
            }
            for plugin in pica_workbench::plugins::OFFICIAL_PLUGINS {
                if custom.plugins.enabled(plugin.id) != before.plugins.enabled(plugin.id) {
                    w.settings_panel
                        .set_plugin_enabled(plugin.id, custom.plugins.enabled(plugin.id));
                }
            }
            w.settings_panel.update_typography(|t| {
                *t = custom.typography;
            });
            if custom.styles != before.styles {
                pending_styles = Some(custom.styles.clone());
            }
        }
        assert!(w.settings_panel.save());
        (
            w.settings_panel.applied_settings(),
            w.settings_panel.take_plugin_transition(),
        )
    };
    let applied = if let Some(styles) = pending_styles {
        let mut next = state.settings_session().borrow().settings().clone();
        next.styles = styles;
        state.settings_session().borrow_mut().save(next).unwrap();
        let saved = state.settings_session().borrow().applied_snapshot();
        for w in state.windows.values_mut() {
            w.settings_panel.sync_from_session();
            let ws = w.sub.workspace_custom_syntax.clone();
            w.syntax_studio.sync_baselines(&saved, &ws);
        }
        saved
    } else {
        applied
    };
    if let Some(transition) = transition {
        state.app.islands.apply_plugin_transition(&transition);
        state.app.github.set_site_publishing_enabled(
            applied
                .plugins
                .enabled(pica_workbench::plugins::ids::SITE_PUBLISHING),
        );
        state.app.github.set_github_manager_enabled(
            applied
                .plugins
                .enabled(pica_workbench::plugins::ids::GITHUB_MANAGER),
        );
        for w in state.windows.values_mut() {
            w.sub
                .apply_plugin_transition(&transition, &applied, &mut state.workspace);
        }
    }
}

// ---------------------------------------------------------------------------
// TestRuntime wrapper (`Deref`/`DerefMut` to `Runtime<WorkbenchState>`)
// ---------------------------------------------------------------------------

/// Cross-platform window chrome & DPI profiles emulated inside Linux/Windows/macOS
/// headless Rune tests so macOS traffic-light insets, fullscreen top bars, and 2x
/// Retina scaling are verified locally in milliseconds instead of waiting for OS CI.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum PlatformProfile {
    /// Linux CSD (`leading = 0`, `trailing = 0`, `top = 0`, `scale = 1.0`).
    LinuxCsd,
    /// Windows native caption buttons (`trailing = 138pt`, `height = TITLEBAR_HEIGHT`, `scale = 1.0`).
    WindowsCaption,
    /// macOS windowed traffic lights (`leading = 78pt`, `height = TITLEBAR_HEIGHT`, `scale = 1.0`).
    MacWindowed,
    /// macOS native fullscreen with revealed menu bar (`top = 28pt`, `height = TITLEBAR_HEIGHT`, `scale = 1.0`).
    MacFullscreenRevealed,
    /// macOS Retina 2x (`leading = 78pt`, `height = TITLEBAR_HEIGHT`, `scale = 2.0`).
    MacRetina2x,
}

impl PlatformProfile {
    pub(crate) const ALL: [Self; 5] = [
        Self::LinuxCsd,
        Self::WindowsCaption,
        Self::MacWindowed,
        Self::MacFullscreenRevealed,
        Self::MacRetina2x,
    ];

    #[must_use]
    pub(crate) fn chrome_insets(self) -> rune::ChromeInsets {
        let mut insets = rune::ChromeInsets::default();
        match self {
            Self::LinuxCsd => {}
            Self::WindowsCaption => {
                insets.height = crate::window::TITLEBAR_HEIGHT;
                insets.trailing = 138.0;
            }
            Self::MacWindowed | Self::MacRetina2x => {
                insets.height = crate::window::TITLEBAR_HEIGHT;
                insets.leading = 78.0;
            }
            Self::MacFullscreenRevealed => {
                insets.height = crate::window::TITLEBAR_HEIGHT;
                insets.top = 28.0;
            }
        }
        if cfg!(target_os = "windows") {
            // On Windows builds, `rune_kit::WindowTitlebar` always renders the 138pt
            // native minimize/maximize/close caption buttons at the right edge.
            insets.trailing = insets.trailing.max(138.0);
        }
        insets
    }

    #[must_use]
    pub(crate) const fn scale(self) -> f32 {
        match self {
            Self::MacRetina2x => 2.0,
            Self::LinuxCsd
            | Self::WindowsCaption
            | Self::MacWindowed
            | Self::MacFullscreenRevealed => 1.0,
        }
    }

    #[must_use]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::LinuxCsd => "linux-csd",
            Self::WindowsCaption => "windows-caption",
            Self::MacWindowed => "mac-windowed",
            Self::MacFullscreenRevealed => "mac-fullscreen",
            Self::MacRetina2x => "mac-retina-2x",
        }
    }
}

pub(crate) struct TestRuntime {
    _temp: Option<TempDir>,
    rt: Box<Runtime<WorkbenchState>>,
}

impl Deref for TestRuntime {
    type Target = Runtime<WorkbenchState>;

    fn deref(&self) -> &Self::Target {
        &self.rt
    }
}

impl DerefMut for TestRuntime {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.rt
    }
}

impl TestRuntime {
    pub(crate) fn adopt_temp_from(&mut self, mut other: Self) {
        self._temp = other._temp.take();
    }

    /// Open the file navigator through the real title bar before exercising
    /// controls that belong to the expanded workspace.
    pub(crate) fn open_navigation(&mut self) {
        if self.main_win().sub.sidebar_collapsed {
            self.click_settle(crate::window::TITLEBAR_SIDEBAR_KEY);
        }
        assert!(self.has_key("navigation-column"));
    }

    pub(crate) fn boot_app(
        temp: Option<TempDir>,
        state: WorkbenchState,
        size: (f32, f32),
        dark: bool,
        strict: bool,
    ) -> Self {
        let mut rt =
            Box::new(crate::window::app(state).headless_runtime(size, Env::new(dark, 1.0)));
        if strict {
            rt.set_paint_keep_strict(true);
            rt.set_strict_keys(true);
            rt.enable_key_warnings();
        }
        rt.frame(0.0);
        rt.frame(FRAME_DT);
        Self { _temp: temp, rt }
    }

    pub(crate) fn boot_ime_app_from(
        temp: Option<TempDir>,
        state: WorkbenchState,
        size: (f32, f32),
        dark: bool,
    ) -> Self {
        let mut rt = Box::new(
            rune::App::new(rune::AppSpec::new(
                "Pica test runtime",
                size,
                || unreachable!("App::init installs the workbench fixture"),
                crate::view::view,
            ))
            .init(move || state)
            .on_ime(crate::input::ime)
            .args(Vec::<String>::new())
            .headless_runtime(size, Env::new(dark, 1.0)),
        );
        rt.frame(0.0);
        Self { _temp: temp, rt }
    }

    pub(crate) fn from_state(state: WorkbenchState, size: (f32, f32), dark: bool) -> Self {
        Self::boot_app(None, state, size, dark, false)
    }

    pub(crate) fn from_state_strict(state: WorkbenchState, size: (f32, f32), dark: bool) -> Self {
        Self::boot_app(None, state, size, dark, true)
    }

    pub(crate) fn root(&self) -> PathBuf {
        self.rt.state.workspace.root().to_path_buf()
    }

    pub(crate) fn main_win(&self) -> &WindowState {
        self.rt.state.windows.get(MAIN_WINDOW_KEY).unwrap()
    }

    pub(crate) fn main_win_mut(&mut self) -> &mut WindowState {
        self.rt.state.windows.get_mut(MAIN_WINDOW_KEY).unwrap()
    }

    pub(crate) fn active_doc(&self) -> DocumentId {
        self.rt.state.active_document().unwrap()
    }

    pub(crate) fn doc_text(&self, id: DocumentId) -> String {
        self.rt.state.document_text(id).unwrap()
    }

    pub(crate) fn active_text(&self) -> String {
        self.doc_text(self.active_doc())
    }

    pub(crate) fn primary_selection(&self, id: DocumentId) -> Selection {
        self.rt
            .state
            .document_and_pane(id)
            .unwrap()
            .1
            .selections()
            .primary()
    }

    pub(crate) fn selection(&self, id: DocumentId) -> (usize, usize) {
        let sel = self.primary_selection(id);
        (sel.anchor.get(), sel.head.get())
    }

    pub(crate) fn caret_head(&self, id: DocumentId) -> usize {
        self.primary_selection(id).head.get()
    }

    pub(crate) fn select_range(&mut self, range: Range<usize>) {
        self.select_range_ext(range, false);
    }

    pub(crate) fn select_range_ext(&mut self, range: Range<usize>, extend: bool) {
        self.rt.update(|s, _| {
            let _ = s.route(MAIN_WINDOW_KEY, |w| {
                w.select_buffer_range(
                    BufferOffset::new(range.start)..BufferOffset::new(range.end),
                    extend,
                );
            });
        });
        self.rt.frame(FRAME_DT);
    }

    pub(crate) fn place_caret(&mut self, offset: usize) {
        self.select_range(offset..offset);
    }

    #[track_caller]
    pub(crate) fn place_caret_at(&mut self, needle: &str) -> usize {
        let src = self.active_text();
        let off = src
            .find(needle)
            .unwrap_or_else(|| panic!("missing needle {needle:?} in active document"));
        self.place_caret(off);
        off
    }

    pub(crate) fn set_projection(&mut self, policy: ProjectionPolicy) {
        self.rt.update(|s, _| {
            let _ = s.route(MAIN_WINDOW_KEY, |w| {
                w.set_projection(policy);
            });
        });
        self.rt.frame(FRAME_DT);
    }

    pub(crate) fn set_theme(&mut self, theme: ThemeSetting) {
        self.rt.update(|s, _| {
            s.windows
                .get_mut(MAIN_WINDOW_KEY)
                .unwrap()
                .settings_panel
                .set_theme(theme);
        });
        self.rt.frame(FRAME_DT);
    }

    pub(crate) fn focus_editor(&mut self) {
        self.rt
            .update(|s, tx| tx.focus(s.active_editor_key(MAIN_WINDOW_KEY), false));
        self.rt.frame(FRAME_DT);
    }

    pub(crate) fn step(&mut self) {
        self.rt.frame(FRAME_DT);
    }

    pub(crate) fn settle_frames(&mut self, count: usize) {
        for _ in 0..count {
            self.rt.frame(FRAME_DT);
        }
    }

    pub(crate) fn settle(&mut self) {
        self.rt.settle_all();
        self.rt.frame(FRAME_DT);
    }

    /// Resizes the headless viewport and runs two full settle+frame passes so
    /// `on_layout -> update_viewport` writes back `sub.viewport_width` on pass 1
    /// and responsive breakpoints/margins re-layout cleanly on pass 2.
    pub(crate) fn resize_settled(&mut self, size: (f32, f32), scale: f32) {
        self.rt.set_viewport(size, scale);
        self.rt.settle_all();
        self.rt.frame(FRAME_DT);
        self.rt.settle_all();
        self.rt.frame(FRAME_DT);
        let synced = self.main_win().sub.viewport_width;
        assert!(
            (synced - size.0).abs() <= 1.0,
            "resize_settled failed to sync sub.viewport_width ({synced}) to target width {}",
            size.0
        );
    }

    /// Applies a cross-platform chrome inset + DPI scale profile and settles both
    /// titlebar geometry and responsive layout in one call.
    pub(crate) fn apply_platform_profile(&mut self, profile: PlatformProfile) {
        let size = self.rt.window_viewport();
        self.rt.set_chrome_insets(profile.chrome_insets());
        self.resize_settled(size, profile.scale());
    }

    pub(crate) fn click_frame(&mut self, key: &str) {
        self.rt.click(key);
        self.rt.frame(FRAME_DT);
    }

    pub(crate) fn click_settle(&mut self, key: &str) {
        self.rt.click(key);
        self.settle();
    }

    pub(crate) fn pointer_click(&mut self, key: &str) {
        let (x, y) = self
            .rt
            .find(key)
            .unwrap_or_else(|| panic!("missing pointer target {key:?}"));
        self.rt.pointer_move(x, y);
        self.rt.pointer_down(x, y);
        self.rt.pointer_up(x, y);
        self.rt.frame(FRAME_DT);
    }

    pub(crate) fn press(&mut self, event: KeyEvent) {
        self.rt.key(event);
        self.rt.frame(FRAME_DT);
    }

    pub(crate) fn press_key(&mut self, key: Key) {
        self.press(KeyEvent::from(key));
    }

    pub(crate) fn press_cmd(&mut self, c: char) {
        self.press(cmd_key(c));
    }

    pub(crate) fn ime_frame(&mut self, event: Ime) {
        self.rt.ime(event);
        self.rt.frame(FRAME_DT);
    }

    pub(crate) fn scroll_wheel(&mut self, key: &str, steps: usize, delta: f32) {
        let (sx, sy) = self
            .rt
            .find(key)
            .unwrap_or_else(|| panic!("missing scroll target {key:?}"));
        for _ in 0..steps {
            self.rt.wheel(sx, sy, delta);
            self.rt.frame(FRAME_DT);
        }
    }

    pub(crate) fn settle_pick(&mut self, probe: impl Fn(&Runtime<WorkbenchState>) -> bool) -> bool {
        for _ in 0..20 {
            self.rt.frame(FRAME_DT);
            if probe(&self.rt) {
                return true;
            }
        }
        false
    }

    pub(crate) fn settle_until(
        &mut self,
        timeout_ms: u64,
        poll_ms: u64,
        mut probe: impl FnMut(&Runtime<WorkbenchState>) -> bool,
    ) -> bool {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        while Instant::now() < deadline {
            self.rt.frame(FRAME_DT);
            if probe(&self.rt) {
                return true;
            }
            if poll_ms > 0 {
                thread::sleep(Duration::from_millis(poll_ms));
            }
        }
        false
    }

    pub(crate) fn wait_for_saves(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.rt.state.app.save_flow.has_in_flight() && Instant::now() < deadline {
            self.rt.update(|s, tx| {
                crate::workbench_host::poll_all(s, MAIN_WINDOW_KEY, tx.clock(), tx);
            });
            thread::sleep(Duration::from_millis(2));
        }
        self.rt.update(|s, tx| {
            crate::workbench_host::poll_all(s, MAIN_WINDOW_KEY, tx.clock(), tx);
        });
        self.rt.frame(FRAME_DT);
    }

    pub(crate) fn has_key(&self, key: &str) -> bool {
        has_live_key(&self.rt, key)
    }

    pub(crate) fn has_key_prefix(&self, prefix: &str) -> bool {
        self.rt
            .elements()
            .iter()
            .any(|e| !e.exiting && e.key.as_deref().is_some_and(|k| k.starts_with(prefix)))
    }

    pub(crate) fn has_text(&self, needle: &str) -> bool {
        self.rt
            .elements()
            .iter()
            .any(|e| !e.exiting && e.text.as_deref().is_some_and(|t| t.contains(needle)))
    }

    pub(crate) fn find_key_prefix(&self, prefix: &str) -> Option<String> {
        self.rt.elements().into_iter().find_map(|e| {
            (!e.exiting)
                .then_some(e.key)
                .flatten()
                .filter(|k| k.starts_with(prefix))
        })
    }

    pub(crate) fn find_key_suffix(&self, suffix: &str) -> Option<String> {
        self.rt.elements().into_iter().find_map(|e| {
            (!e.exiting)
                .then_some(e.key)
                .flatten()
                .filter(|k| k.ends_with(suffix))
        })
    }

    pub(crate) fn keys_with_prefix(&self, prefix: &str) -> Vec<String> {
        self.rt
            .elements()
            .into_iter()
            .filter_map(|e| {
                (!e.exiting)
                    .then_some(e.key)
                    .flatten()
                    .filter(|k| k.starts_with(prefix))
            })
            .collect()
    }

    #[track_caller]
    pub(crate) fn element(&self, key: &str) -> ElementInfo {
        live_element(&self.rt, key)
    }

    #[track_caller]
    pub(crate) fn element_rect(&self, key: &str) -> [f32; 4] {
        self.element(key).rect
    }

    pub(crate) fn with_tx(&mut self, f: impl FnOnce(&mut WorkbenchState, &mut Tx)) {
        self.rt.update(f);
        self.rt.frame(FRAME_DT);
    }

    pub(crate) fn apply_mcp_inline_edits(&mut self, agent: &str, edits: &[(&str, &str, &str)]) {
        self.rt.update(|s, tx| {
            for &(rel, old_str, new_str) in edits {
                let read = s
                    .workspace
                    .mcp_mut()
                    .execute_command(agent, "doc_read", serde_json::json!({ "path": rel }), None)
                    .unwrap();
                let rev = read["revision"].as_u64().unwrap();
                let text = read["text"].as_str().unwrap();
                let start = text.find(old_str).unwrap();
                let end = start + old_str.len();
                let out = s
                    .workspace
                    .mcp_mut()
                    .execute_command(
                        agent,
                        "doc_apply_edits",
                        serde_json::json!({
                            "path": rel,
                            "expected_revision": rev,
                            "edits": [{"range": {"start": start, "end": end}, "replacement": new_str}]
                        }),
                        Some(pica_mcp::WriteMode::InlineReview),
                    )
                    .unwrap();
                assert_eq!(out["inline_review"], true);
            }
            crate::workbench_host::drain_live_workspace_effects(s, MAIN_WINDOW_KEY, tx);
        });
        self.rt.frame(FRAME_DT);
    }
}

/// Dual-actor concurrency harness (#599 §6.4): opens a **watched** workspace
/// (never `.unwatched()`), routes edits through the real desktop CLI/IPC
/// command handler, and actively interleaves human `pointer_move`, `wheel`,
/// and `click(Keep|Undo)` inputs so Rune's `CommitWhy::INPUT` defeats the
/// `unprompted` zero-animation shield just like on a real desktop session.
pub(crate) struct AgentBurstHarness {
    pub(crate) rt: TestRuntime,
    pub(crate) rel_path: String,
    pub(crate) doc_id: DocumentId,
    pointer_step: usize,
}

impl AgentBurstHarness {
    pub(crate) fn open(rel_path: &str, content: &str, size: (f32, f32)) -> Self {
        let rt = TestWorkbench::new()
            .with_file(rel_path, content)
            .enable_all_plugins()
            .open_markdown(rel_path)
            .live()
            .boot_strict(size, true);
        let doc_id = rt.active_doc();
        Self {
            rt,
            rel_path: rel_path.to_owned(),
            doc_id,
            pointer_step: 0,
        }
    }

    /// Dispatches a real CLI/IPC command against the watched live workspace.
    pub(crate) fn run_cli(
        &mut self,
        command: &str,
        args: serde_json::Value,
        client: &str,
        mode: Option<&str>,
    ) -> Result<serde_json::Value, String> {
        let ws = self.rt.state.workspace.root().to_path_buf();
        let mut out: Result<serde_json::Value, String> = Err("uninitialized".to_owned());
        self.rt.update(|s, tx| {
            out = crate::workbench_host::handle_cli_command(
                s,
                MAIN_WINDOW_KEY,
                Some(ws.as_path()),
                command,
                args,
                Some(client),
                mode,
                tx,
            )
            .map_err(|(code, msg)| format!("{code}: {msg}"));
        });
        out
    }

    /// Reads the live revision token of the active document via `doc_read`.
    pub(crate) fn read_revision(&mut self, client: &str) -> u64 {
        let res = self
            .run_cli(
                "doc_read",
                serde_json::json!({ "path": self.rel_path }),
                client,
                None,
            )
            .expect("doc_read");
        res["revision"].as_u64().expect("revision u64")
    }

    /// Applies one `doc_apply_edits` replacement through the real IPC router.
    pub(crate) fn apply_edit(
        &mut self,
        client: &str,
        mode: &str,
        range: Range<usize>,
        replacement: &str,
    ) -> serde_json::Value {
        let rev = self.read_revision(client);
        self.run_cli(
            "doc_apply_edits",
            serde_json::json!({
                "path": self.rel_path,
                "expected_revision": rev,
                "edits": [{
                    "range": { "start": range.start, "end": range.end },
                    "replacement": replacement,
                }],
            }),
            client,
            Some(mode),
        )
        .expect("doc_apply_edits")
    }

    /// Moves the pointer across the document viewport to inject real `CommitWhy::INPUT`.
    pub(crate) fn jiggle_pointer(&mut self) {
        self.pointer_step = self.pointer_step.wrapping_add(1);
        let dx = ((self.pointer_step % 9) as f32) * 14.0;
        let dy = ((self.pointer_step % 7) as f32) * 12.0;
        let (x, y) = self.rt.find("document-scroll").unwrap_or((480.0, 320.0));
        self.rt.pointer_move(x + dx - 40.0, y + dy - 30.0);
        let _ = self.rt.frame(FRAME_DT);
    }

    /// Dispatches one mouse-wheel scroll step over `document-scroll`.
    pub(crate) fn wheel_step(&mut self, delta_y: f32) {
        let (x, y) = self.rt.find("document-scroll").unwrap_or((480.0, 320.0));
        self.rt.wheel(x, y, delta_y);
        let _ = self.rt.frame(FRAME_DT);
    }

    /// Simulates an external file overwrite + desktop disk reload (`replace_from_disk`
    /// -> `notify_windows_doc_reloaded` -> `invalidate_tracked_dependents`).
    pub(crate) fn reload_from_disk(&mut self, new_content: &str) {
        let abs = self.rt.state.workspace.root().join(&self.rel_path);
        fs::write(&abs, new_content).expect("write external file");
        let doc_id = self.doc_id;
        self.rt.update(|s, tx| {
            let _ = s
                .workspace
                .reload_document_from_disk(doc_id)
                .expect("reload_document_from_disk");
            crate::workbench_host::notify_windows_doc_reloaded(s, doc_id, false);
            tx.instant();
        });
    }
}

// ---------------------------------------------------------------------------
// Shared binary & Markdown fixtures
// ---------------------------------------------------------------------------

/// Valid 1x1 transparent RGBA PNG bytes.
pub(crate) const MINIMAL_PNG_BYTES: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00,
    0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE,
    0x42, 0x60, 0x82,
];

/// Builds a valid 16-bit mono PCM WAV buffer with silent frames.
pub(crate) fn minimal_wav_bytes(sample_rate: u32, frames: usize) -> Vec<u8> {
    let data_bytes = (frames * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1_u16.to_le_bytes()); // mono
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    out.extend_from_slice(&2_u16.to_le_bytes());
    out.extend_from_slice(&16_u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    out.resize(44 + data_bytes as usize, 0);
    out
}

/// Minimal header-valid PDF stub bytes.
pub(crate) const MINIMAL_PDF_BYTES: &[u8] = b"%PDF-1.4\n%%EOF\n";

/// Shared rich multi-feature Markdown fixture covering frontmatter, CJK/English prose,
/// inline/display math, 2D GFM table, quotes, callouts, tasks, code block, and HR.
pub(crate) const RICH_AUDIT_MD: &str = "\
---
title: 排版引擎审计文档
draft: false
---

# 矩阵分解与谱定理 $\\lambda_i \\ge 0$

本段包含 **醒目粗体强调**、*斜体*、`inline_code()`、~~删除线~~、[参考链接](https://example.com) 以及行内公式 $E = mc^2$ 和 $\\sum_{i=1}^n x_i^2$，用于验证中文与英文混排、换行和行高余量绝对不会重叠。

## 2. 表格内的公式与粗体 $\\det(A - \\lambda I) = 0$

| 算法名称 | 复杂度表达式 | 备注说明 |
| :--- | :---: | ---: |
| **快速傅里叶变换** | $O(n \\log n)$ | 频域卷积 |
| 奇异值分解 `SVD` | $A = U \\Sigma V^T$ | 低秩逼近 |
| 高斯积分 | $\\int_{-\\infty}^{\\infty} e^{-x^2}\\,dx = \\sqrt{\\pi}$ | 正态归一化 |

### 2.1 引用块与提示卡片

> 排版引擎必须为左边框与内边距预留安全距离，即使正文包含 **长粗体片段** 和公式 $\\alpha + \\beta = \\gamma$ 也不允许撞边或重叠。
>
> 第二段引用正文同样需要清晰的垂直间距。

> [!NOTE]
> 这是一个多行 Callout 提示卡片，带有 **强调关键词**、`LayoutEngine` 和公式 $\\nabla \\cdot \\mathbf{E} = \\rho / \\varepsilon_0$。
>
> 第二行内容验证卡片内叶节点绝不重叠。

## 3. 列表、代码与块级公式

- [x] **零重叠排版约束**：行高随最大行内缩放自动扩张
- [ ] 支持块级公式、表格公式与大纲公式同步渲染
  - 嵌套子项验证缩进与行距

```rust
fn solve_block_metrics(base_size: f32, scale: f32) -> f32 {
    (base_size * scale).clamp(10.0, 56.0)
}
```

$$
\\mathcal{F}\\{f\\}(\\omega) = \\int_{-\\infty}^{\\infty} f(t)\\,e^{-i\\omega t}\\,dt
$$

---

收尾段落验证分隔线后的垂直节奏与底边距。
";

/// Shared custom-syntax TOML fixture with `@@...@@` inline tag and collapsible `:::fold` block.
pub(crate) const CUSTOM_SYNTAX_FOLD_TOML: &str = r##"
[[inline]]
id = "focus-tag"
name = "重点标记"
start = "@@"
end = "@@"
color = "#B45309"
background = "#FEF3C7"
border_radius = 4.0
font_scale = 1.25
icon_prefix = "★ "
bold = true
export = "bold"

[[block]]
id = "fold-block"
name = "折叠详情"
kind = "fenced"
fence_type = "fold"
background = "amber"
border_color = "amber"
border_radius = 8.0
accent_bar_color = "amber"
margin_y = 10.0
padding_x = 16.0
padding_y = 10.0
collapsible = true
default_collapsed = true
export = "html_details"
"##;
