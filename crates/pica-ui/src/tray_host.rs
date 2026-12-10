//! OS menu bar / system tray host (`rune::Tray`) for instant Quick Note summoning
//! and one-click Workspace switching.
//!
//! - Uses a crisp monochrome template `> #` silhouette on macOS (`NSStatusBar`) so
//!   macOS automatically adapts it to light and dark menu bars.
//! - Uses the canonical dark-tile `> #` mark on Linux / Windows.
//! - Strictly disabled in headless and isolated test runs (`rune::is_headless()` or
//!   `isolated == true`), while keeping its menu builder and event decoder 100%
//!   unit-testable.

use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use rune::{Tray, TrayEvent, TrayIcon, TrayItem, TraySpec, Waker};

use crate::i18n::tr;

const ID_QUICK_NOTE: &str = "pica-tray-quick-note";
const ID_OPEN_FOLDER: &str = "pica-tray-open-folder";
const ID_OPEN_FILE: &str = "pica-tray-open-file";
const ID_OPEN_LAUNCHER: &str = "pica-tray-launcher";
const ID_QUIT: &str = "pica-tray-quit";
const WORKSPACE_ID_PREFIX: &str = "pica-tray-ws-";
const MAX_TRAY_WORKSPACES: usize = 6;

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
    /// Focus the main Pica window (primary tray activation when menu is empty).
    FocusApp,
    /// Request a dirty-guarded application quit.
    Quit,
}

/// Manages the optional native menu bar tray icon and its queued UI-thread actions.
pub(crate) struct TrayHost {
    tray: Option<Tray>,
    queue: Arc<Mutex<VecDeque<TrayAction>>>,
    workspace_map: Arc<Mutex<Vec<(String, PathBuf)>>>,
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

    /// Synchronizes tray visibility and menu items with settings, locale, and
    /// pinned/recent Workspaces. Must be called from the main UI thread (required
    /// by macOS `NSStatusBar`).
    pub(crate) fn sync(
        &mut self,
        enabled: bool,
        isolated: bool,
        locale_tag: &str,
        workspaces: &[(PathBuf, bool)],
    ) {
        if isolated || rune::is_headless() || !enabled {
            if self.tray.is_some() {
                self.tray = None;
                self.last_signature = None;
            }
            if !enabled {
                self.creation_failed = false;
            }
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
        if let Ok(mut map) = self.workspace_map.lock() {
            *map = mapping;
        }

        if let Some(tray) = &self.tray {
            tray.set_menu(menu_items);
            self.last_signature = Some(signature);
            return;
        }

        let is_macos = cfg!(target_os = "macos");
        let icon_png = match crate::app_icon::render_tray_icon_png(is_macos, 44) {
            Ok(bytes) => bytes,
            Err(_) => {
                self.creation_failed = true;
                return;
            }
        };
        let icon = match TrayIcon::from_png(&icon_png) {
            Ok(icon) => icon.template(is_macos),
            Err(_) => {
                self.creation_failed = true;
                return;
            }
        };

        let spec = TraySpec::new("com.pica.desktop.tray", "Pica", icon)
            .tooltip("Pica")
            .menu(menu_items)
            .menu_on_primary_click(true);

        let queue = Arc::clone(&self.queue);
        let ws_map = Arc::clone(&self.workspace_map);
        let waker_slot = Arc::clone(&self.waker);

        match Tray::new(spec, move |event| {
            let action = {
                let map = ws_map.lock().ok();
                decode_tray_event(&event, map.as_deref().map_or(&[], Vec::as_slice))
            };
            if let Some(action) = action {
                if let Ok(mut q) = queue.lock() {
                    q.push_back(action);
                }
                if let Ok(slot) = waker_slot.lock()
                    && let Some(wake) = slot.as_ref()
                {
                    wake();
                }
            }
        }) {
            Ok(tray) => {
                self.tray = Some(tray);
                self.last_signature = Some(signature);
            }
            Err(_) => {
                self.creation_failed = true;
            }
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

fn menu_signature(locale_tag: &str, workspaces: &[(PathBuf, bool)]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    locale_tag.hash(&mut hasher);
    workspaces.hash(&mut hasher);
    hasher.finish()
}

/// Builds the tray menu item list and corresponding `(id, workspace_path)` map.
pub(crate) fn build_tray_menu_items(
    workspaces: &[(PathBuf, bool)],
) -> (Vec<TrayItem>, Vec<(String, PathBuf)>) {
    let mut items = Vec::new();
    let mut mapping = Vec::new();

    items.push(TrayItem::action(
        ID_QUICK_NOTE,
        tr("shell.tray_new_quick_note"),
    ));

    if !workspaces.is_empty() {
        items.push(TrayItem::Separator);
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
    items.push(TrayItem::action(
        ID_OPEN_LAUNCHER,
        tr("shell.tray_open_launcher"),
    ));
    items.push(TrayItem::Separator);
    items.push(TrayItem::action(ID_QUIT, tr("shell.tray_quit")));

    (items, mapping)
}

/// Decodes one [`TrayEvent`] into a [`TrayAction`] using the current workspace ID map.
pub(crate) fn decode_tray_event(
    event: &TrayEvent,
    workspace_map: &[(String, PathBuf)],
) -> Option<TrayAction> {
    match event {
        TrayEvent::Activate { .. } => Some(TrayAction::FocusApp),
        TrayEvent::Menu(id) => match id.as_str() {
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
mod tests {
    use super::*;

    #[test]
    fn tray_menu_lists_quick_note_pinned_workspaces_and_decodes_actions() {
        let ws = vec![
            (PathBuf::from("/tmp/pica-notes"), true),
            (PathBuf::from("/tmp/research"), false),
        ];
        let (items, map) = build_tray_menu_items(&ws);
        assert_eq!(map.len(), 2);
        assert!(items.iter().any(|i| matches!(
            i,
            TrayItem::Action { id, label, .. }
                if id == "pica-tray-ws-0" && label.contains("★") && label.contains("pica-notes")
        )));
        assert_eq!(
            decode_tray_event(&TrayEvent::Menu(ID_QUICK_NOTE.to_owned()), &map),
            Some(TrayAction::NewQuickNote)
        );
        assert_eq!(
            decode_tray_event(&TrayEvent::Menu("pica-tray-ws-1".to_owned()), &map),
            Some(TrayAction::OpenWorkspace(PathBuf::from("/tmp/research")))
        );
        assert_eq!(
            decode_tray_event(&TrayEvent::Menu(ID_OPEN_LAUNCHER.to_owned()), &map),
            Some(TrayAction::OpenLauncher)
        );
        assert_eq!(
            decode_tray_event(&TrayEvent::Menu(ID_QUIT.to_owned()), &map),
            Some(TrayAction::Quit)
        );
    }

    #[test]
    fn tray_host_stays_disabled_in_isolated_or_headless_mode() {
        let mut host = TrayHost::new();
        host.sync(true, true, "en", &[]);
        assert!(host.tray.is_none());
        assert!(host.drain().is_empty());
    }
}
