//! OS menu bar / system tray host (`rune::Tray`) for instant Quick Note summoning
//! and one-click Workspace switching.
//!
//! - Uses a crisp monochrome template `> #` silhouette on macOS (`NSStatusBar`) so
//!   macOS automatically adapts it to light and dark menu bars.
//! - Uses the canonical dark-tile `> #` mark on Linux / Windows.
//! - Keeps a clear, lightweight "Pica Quick Entry" menu hierarchy with localized
//!   hover tooltip, accessibility label, and deterministic `menu_on_primary_click`
//!   vs `TrayEvent::Activate` event filtering.
//! - Strictly disabled in headless and isolated test runs (`rune::is_headless()` or
//!   `isolated == true`), while keeping its menu builder, event router, and lifecycle
//!   sync 100% unit-testable.

use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rune::{Tray, TrayEvent, TrayIcon, TrayItem, TraySpec, Waker};

use crate::i18n::tr;

pub(crate) const TRAY_ID: &str = "com.pica.desktop.tray";
pub(crate) const ID_HEADER: &str = "pica-tray-header";
pub(crate) const ID_QUICK_NOTE: &str = "pica-tray-quick-note";
pub(crate) const ID_WORKSPACES_HEADER: &str = "pica-tray-workspaces-header";
pub(crate) const ID_OPEN_FOLDER: &str = "pica-tray-open-folder";
pub(crate) const ID_OPEN_FILE: &str = "pica-tray-open-file";
pub(crate) const ID_OPEN_LAUNCHER: &str = "pica-tray-launcher";
pub(crate) const ID_QUIT: &str = "pica-tray-quit";
pub(crate) const WORKSPACE_ID_PREFIX: &str = "pica-tray-ws-";
pub(crate) const MAX_TRAY_WORKSPACES: usize = 6;

/// Window after `TrayEvent::MenuOpened` during which a concurrent or trailing
/// `TrayEvent::Activate` is suppressed so it never steals focus from or dismisses
/// the native OS tray menu.
pub(crate) const MENU_ACTIVATE_SUPPRESS_WINDOW: Duration = Duration::from_millis(600);

/// Deduplication window for repeated standalone `TrayEvent::Activate` clicks on
/// hosts that do not honor `ItemIsMenu = true`.
pub(crate) const ACTIVATE_DEDUP_WINDOW: Duration = Duration::from_millis(150);

/// Decoded action emitted from the native OS menu bar / tray icon.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TrayAction {
    /// Start a blank Quick Note in the Inbox folder and focus the window.
    NewQuickNote,
    /// Switch to the chosen pinned or recent Workspace directory.
    OpenWorkspace(PathBuf),
    /// Show the native Open Folder picker to open a folder as a Workspace.
    OpenFolderDialog,
    /// Show the native Open File picker to open a single file.
    OpenFileDialog,
    /// Return to the Workspace Launcher screen and focus the window.
    OpenLauncher,
    /// Focus the main Pica window (fallback on Activate-only tray hosts).
    FocusApp,
    /// Request a dirty-guarded application quit.
    Quit,
}

/// Configuration passed when creating a new native or test tray backend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TrayCreateConfig {
    pub(crate) id: &'static str,
    pub(crate) title: String,
    pub(crate) tooltip: String,
    pub(crate) accessibility_label: String,
    pub(crate) menu: Vec<TrayItem>,
    pub(crate) menu_on_primary_click: bool,
}

pub(crate) type TrayEventHandler = Box<dyn Fn(TrayEvent) + Send + Sync + 'static>;
pub(crate) type TrayCreateResult = Result<Box<dyn TrayHandle>, String>;

pub(crate) trait TrayHandle {
    fn set_menu(&self, menu: Vec<TrayItem>);
    fn set_tooltip(&self, tooltip: String);
    fn set_accessibility_label(&self, label: String);
    #[cfg(target_os = "linux")]
    fn set_title(&self, title: String);
}

impl TrayHandle for Tray {
    fn set_menu(&self, menu: Vec<TrayItem>) {
        Tray::set_menu(self, menu);
    }

    fn set_tooltip(&self, tooltip: String) {
        Tray::set_tooltip(self, tooltip);
    }

    fn set_accessibility_label(&self, label: String) {
        Tray::set_accessibility_label(self, label);
    }

    #[cfg(target_os = "linux")]
    fn set_title(&self, title: String) {
        Tray::set_title(self, title);
    }
}

/// Stateful event filter guarding `menu_on_primary_click(true)` against hosts
/// that emit `TrayEvent::Activate` alongside or immediately around a native
/// menu open, while preserving `FocusApp` fallback on Activate-only hosts.
#[derive(Debug, Default)]
pub(crate) struct TrayEventRouter {
    last_menu_opened_at: Option<Instant>,
    last_activate_at: Option<Instant>,
}

impl TrayEventRouter {
    /// Clears transient click/menu suppression state (called on tray recreate/teardown).
    pub(crate) fn reset(&mut self) {
        self.last_menu_opened_at = None;
        self.last_activate_at = None;
    }

    /// Routes one [`TrayEvent`] into `queue`, returning `true` only when a new
    /// action was enqueued and the main UI loop should be woken.
    pub(crate) fn route(
        &mut self,
        event: &TrayEvent,
        now: Instant,
        workspace_map: &[(String, PathBuf)],
        queue: &mut VecDeque<TrayAction>,
    ) -> bool {
        match event {
            TrayEvent::MenuOpened => {
                self.last_menu_opened_at = Some(now);
                // Drop any stale FocusApp queued right before MenuOpened in the
                // same click burst so the main window never steals focus from
                // the opening OS tray menu.
                queue.retain(|action| !matches!(action, TrayAction::FocusApp));
                false
            }
            TrayEvent::Menu(_) => {
                self.last_menu_opened_at = None;
                self.last_activate_at = None;
                // Explicit menu picks own window focus; discard any pending FocusApp.
                queue.retain(|action| !matches!(action, TrayAction::FocusApp));
                if let Some(action) = decode_tray_event(event, workspace_map) {
                    queue.push_back(action);
                    true
                } else {
                    false
                }
            }
            TrayEvent::Activate { .. } => {
                if self.last_menu_opened_at.is_some_and(|opened| {
                    now.saturating_duration_since(opened) < MENU_ACTIVATE_SUPPRESS_WINDOW
                }) {
                    return false;
                }
                if queue
                    .iter()
                    .any(|action| matches!(action, TrayAction::FocusApp))
                    || self.last_activate_at.is_some_and(|prev| {
                        now.saturating_duration_since(prev) < ACTIVATE_DEDUP_WINDOW
                    })
                {
                    return false;
                }
                self.last_activate_at = Some(now);
                queue.push_back(TrayAction::FocusApp);
                true
            }
            _ => false,
        }
    }
}

/// Manages the optional native menu bar tray icon and its queued UI-thread actions.
pub(crate) struct TrayHost {
    tray: Option<Box<dyn TrayHandle>>,
    queue: Arc<Mutex<VecDeque<TrayAction>>>,
    workspace_map: Arc<Mutex<Vec<(String, PathBuf)>>>,
    event_router: Arc<Mutex<TrayEventRouter>>,
    waker: Arc<Mutex<Option<Waker>>>,
    last_signature: Option<u64>,
    creation_failed: bool,
}

impl Default for TrayHost {
    fn default() -> Self {
        Self::new()
    }
}

impl TrayHost {
    pub(crate) fn new() -> Self {
        Self {
            tray: None,
            queue: Arc::new(Mutex::new(VecDeque::new())),
            workspace_map: Arc::new(Mutex::new(Vec::new())),
            event_router: Arc::new(Mutex::new(TrayEventRouter::default())),
            waker: Arc::new(Mutex::new(None)),
            last_signature: None,
            creation_failed: false,
        }
    }

    /// Installs the Rune [`Waker`] used to notify the main event loop on tray clicks.
    pub(crate) fn install_waker(&mut self, waker: Waker) {
        if let Ok(mut slot) = self.waker.lock() {
            *slot = Some(waker);
        }
    }

    /// Synchronizes tray visibility, localized tooltip/labels, and menu items with
    /// settings, locale, and pinned/recent Workspaces. Must be called from the main
    /// UI thread (required by macOS `NSStatusBar`).
    pub(crate) fn sync(
        &mut self,
        enabled: bool,
        isolated: bool,
        locale_tag: &str,
        workspaces: &[(PathBuf, bool)],
    ) {
        if isolated || rune::is_headless() {
            self.clear_live_tray(!enabled);
            return;
        }
        self.sync_with_backend(enabled, locale_tag, workspaces, create_native_tray);
    }

    pub(crate) fn sync_with_backend<F>(
        &mut self,
        enabled: bool,
        locale_tag: &str,
        workspaces: &[(PathBuf, bool)],
        create_backend: F,
    ) where
        F: FnOnce(TrayCreateConfig, TrayEventHandler) -> TrayCreateResult,
    {
        if !enabled {
            self.clear_live_tray(true);
            return;
        }
        if self.creation_failed {
            return;
        }

        let top_workspaces: Vec<(PathBuf, bool)> = workspaces
            .iter()
            .filter(|(p, _)| p.is_dir())
            .take(MAX_TRAY_WORKSPACES)
            .cloned()
            .collect();

        let signature = menu_signature(locale_tag, &top_workspaces);
        if self.tray.is_some() && self.last_signature == Some(signature) {
            return;
        }

        let (menu_items, mapping) = build_tray_menu_items(&top_workspaces);
        let tooltip = tray_tooltip();
        let header = tray_header_label();
        if let Ok(mut map) = self.workspace_map.lock() {
            *map = mapping;
        }

        if let Some(tray) = &self.tray {
            tray.set_menu(menu_items);
            tray.set_tooltip(tooltip.clone());
            tray.set_accessibility_label(tooltip);
            #[cfg(target_os = "linux")]
            tray.set_title(header);
            #[cfg(not(target_os = "linux"))]
            let _ = header;
            self.last_signature = Some(signature);
            return;
        }

        if let Ok(mut router) = self.event_router.lock() {
            router.reset();
        }

        let config = TrayCreateConfig {
            id: TRAY_ID,
            title: header,
            tooltip: tooltip.clone(),
            accessibility_label: tooltip,
            menu: menu_items,
            menu_on_primary_click: true,
        };

        let queue = Arc::clone(&self.queue);
        let ws_map = Arc::clone(&self.workspace_map);
        let router = Arc::clone(&self.event_router);
        let waker_slot = Arc::clone(&self.waker);

        let on_event: TrayEventHandler = Box::new(move |event| {
            let should_wake = {
                let map = ws_map.lock().ok();
                let map_slice = map.as_deref().map_or(&[][..], Vec::as_slice);
                match (router.lock(), queue.lock()) {
                    (Ok(mut r), Ok(mut q)) => r.route(&event, Instant::now(), map_slice, &mut q),
                    _ => false,
                }
            };
            if should_wake
                && let Ok(slot) = waker_slot.lock()
                && let Some(wake) = slot.as_ref()
            {
                wake();
            }
        });

        match create_backend(config, on_event) {
            Ok(tray) => {
                self.tray = Some(tray);
                self.last_signature = Some(signature);
            }
            Err(_) => {
                self.creation_failed = true;
            }
        }
    }

    fn clear_live_tray(&mut self, reset_failure: bool) {
        if self.tray.is_some() {
            self.tray = None;
            self.last_signature = None;
        }
        if reset_failure {
            self.creation_failed = false;
        }
        if let Ok(mut map) = self.workspace_map.lock() {
            map.clear();
        }
        if let Ok(mut q) = self.queue.lock() {
            q.clear();
        }
        if let Ok(mut router) = self.event_router.lock() {
            router.reset();
        }
    }

    /// Drains all pending [`TrayAction`] items queued by the native tray thread.
    pub(crate) fn drain(&mut self) -> Vec<TrayAction> {
        let Ok(mut q) = self.queue.lock() else {
            return Vec::new();
        };
        q.drain(..).collect()
    }
}

fn create_native_tray(config: TrayCreateConfig, on_event: TrayEventHandler) -> TrayCreateResult {
    let is_macos = cfg!(target_os = "macos");
    let icon_png = crate::app_icon::render_tray_icon_png(is_macos, 44)?;
    let icon = TrayIcon::from_png(&icon_png)
        .map_err(|err| err.to_string())?
        .template(is_macos);

    let spec = TraySpec::new(config.id, config.title, icon)
        .tooltip(config.tooltip)
        .menu(config.menu)
        .menu_on_primary_click(config.menu_on_primary_click);

    let tray = Tray::new(spec, on_event).map_err(|err| err.to_string())?;
    tray.set_accessibility_label(config.accessibility_label);
    Ok(Box::new(tray))
}

/// Localized hover tooltip explaining the tray icon's global Quick Entry role.
pub(crate) fn tray_tooltip() -> String {
    tr("shell.tray_tooltip")
}

/// Localized top-of-menu header label (`Pica Quick Entry` / `Pica 快速入口`).
pub(crate) fn tray_header_label() -> String {
    tr("shell.tray_header")
}

fn menu_signature(locale_tag: &str, workspaces: &[(PathBuf, bool)]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    locale_tag.hash(&mut hasher);
    workspaces.hash(&mut hasher);
    hasher.finish()
}

/// Builds the grouped tray menu item list and corresponding `(id, workspace_path)` map.
///
/// Hierarchy:
/// 1. Disabled header (`Pica Quick Entry` / `Pica 快速入口`) + `New Quick Note`
/// 2. Pinned & Recent Workspaces section (disabled section header + up to 6 entries)
/// 3. `Open Folder as Workspace…` + `Open Single File…`
/// 4. `Open Launcher`
/// 5. `Quit Pica`
pub(crate) fn build_tray_menu_items(
    workspaces: &[(PathBuf, bool)],
) -> (Vec<TrayItem>, Vec<(String, PathBuf)>) {
    let mut items = Vec::new();
    let mut mapping = Vec::new();

    items.push(TrayItem::action(ID_HEADER, tray_header_label()).enabled(false));
    items.push(TrayItem::action(
        ID_QUICK_NOTE,
        tr("shell.tray_new_quick_note"),
    ));

    if !workspaces.is_empty() {
        items.push(TrayItem::Separator);
        items.push(
            TrayItem::action(ID_WORKSPACES_HEADER, tr("shell.tray_workspaces_section"))
                .enabled(false),
        );
        for (idx, (path, pinned)) in workspaces.iter().take(MAX_TRAY_WORKSPACES).enumerate() {
            let id = format!("{WORKSPACE_ID_PREFIX}{idx}");
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .map_or_else(|| path.display().to_string(), str::to_owned);
            let label = if *pinned { format!("★ {name}") } else { name };
            items.push(TrayItem::action(id.clone(), label));
            mapping.push((id, path.clone()));
        }
    }

    items.push(TrayItem::Separator);
    items.push(TrayItem::action(
        ID_OPEN_FOLDER,
        tr("shell.tray_open_folder"),
    ));
    items.push(TrayItem::action(ID_OPEN_FILE, tr("shell.tray_open_file")));
    items.push(TrayItem::Separator);
    items.push(TrayItem::action(
        ID_OPEN_LAUNCHER,
        tr("shell.tray_open_launcher"),
    ));
    items.push(TrayItem::Separator);
    items.push(TrayItem::action(ID_QUIT, tr("shell.tray_quit")));

    (items, mapping)
}

/// Decodes one [`TrayEvent`] into a [`TrayAction`] using the current workspace ID map.
///
/// Disabled section headers (`ID_HEADER`, `ID_WORKSPACES_HEADER`), `MenuOpened`,
/// `HostChanged`, and unknown menu IDs decode to `None`.
pub(crate) fn decode_tray_event(
    event: &TrayEvent,
    workspace_map: &[(String, PathBuf)],
) -> Option<TrayAction> {
    match event {
        TrayEvent::Activate { .. } => Some(TrayAction::FocusApp),
        TrayEvent::Menu(id) => match id.as_str() {
            ID_HEADER | ID_WORKSPACES_HEADER => None,
            ID_QUICK_NOTE => Some(TrayAction::NewQuickNote),
            ID_OPEN_FOLDER => Some(TrayAction::OpenFolderDialog),
            ID_OPEN_FILE => Some(TrayAction::OpenFileDialog),
            ID_OPEN_LAUNCHER => Some(TrayAction::OpenLauncher),
            ID_QUIT => Some(TrayAction::Quit),
            other => workspace_map
                .iter()
                .find(|(mapped_id, _)| mapped_id == other)
                .map(|(_, path)| TrayAction::OpenWorkspace(path.clone())),
        },
        _ => None,
    }
}

#[cfg(test)]
#[path = "tray_host_tests.rs"]
mod tests;
