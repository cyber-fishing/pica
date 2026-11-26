//! The application state shared by every window: recent places and the last
//! window frame, persisted through `pica-settings`.

use std::path::{Path, PathBuf};

use gpui::{App, Global};
use pica_settings::{AppState, RecentEntry, RecentKind, WindowFrame};

use crate::keymap;

/// The loaded state and where it is saved (`None`: nothing is written).
struct StateGlobal {
    state: AppState,
    path: Option<PathBuf>,
}

impl Global for StateGlobal {}

/// Installs `state`, saving it to `path` from now on.
pub fn install(state: AppState, path: Option<PathBuf>, cx: &mut App) {
    cx.set_global(StateGlobal { state, path });
}

/// The recent places, newest first. Empty before [`install`].
#[must_use]
pub fn recents(cx: &App) -> Vec<RecentEntry> {
    cx.try_global::<StateGlobal>()
        .map(|global| global.state.recents().to_vec())
        .unwrap_or_default()
}

/// The recorded window frame, if any.
#[must_use]
pub fn window_frame(cx: &App) -> Option<WindowFrame> {
    cx.try_global::<StateGlobal>()
        .and_then(|global| global.state.window)
}

/// Remembers `path` as the most recently opened place and refreshes the menu.
pub fn record_recent(path: &Path, kind: RecentKind, cx: &mut App) {
    change_recents(cx, |state| state.push_recent(path.to_path_buf(), kind));
}

/// Forgets one place that can no longer be opened.
pub fn forget_recent(path: &Path, cx: &mut App) {
    change_recents(cx, |state| state.forget_recent(path));
}

/// Forgets every recent place.
pub fn clear_recents(cx: &mut App) {
    change_recents(cx, AppState::clear_recents);
}

/// Updates the in-memory window frame; [`persist`] writes it out.
pub fn remember_window(frame: WindowFrame, cx: &mut App) {
    if cx.has_global::<StateGlobal>() {
        cx.global_mut::<StateGlobal>().state.window = Some(frame);
    }
}

/// Writes the state to disk. A failure only costs the next launch its memory
/// of recent places, so it is reported on stderr and otherwise ignored.
pub fn persist(cx: &App) {
    let Some(global) = cx.try_global::<StateGlobal>() else {
        return;
    };
    let Some(path) = &global.path else { return };
    if let Err(error) = global.state.save(path) {
        eprintln!("pica: cannot save the application state: {error}");
    }
}

fn change_recents(cx: &mut App, change: impl FnOnce(&mut AppState)) {
    if !cx.has_global::<StateGlobal>() {
        return;
    }
    change(&mut cx.global_mut::<StateGlobal>().state);
    persist(cx);
    keymap::refresh_menus(cx);
}

/// How a recent place is named in the menu: its path, with the home folder
/// shown as `~`.
#[must_use]
pub fn recent_label(path: &Path) -> String {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    label_relative_to(path, home.as_deref())
}

fn label_relative_to(path: &Path, home: Option<&Path>) -> String {
    match home.and_then(|home| path.strip_prefix(home).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_home_folder_is_abbreviated() {
        let home = Path::new("/Users/小明");
        assert_eq!(
            label_relative_to(Path::new("/Users/小明/笔记 本/日记.md"), Some(home)),
            "~/笔记 本/日记.md"
        );
        assert_eq!(label_relative_to(home, Some(home)), "~");
        assert_eq!(
            label_relative_to(Path::new("/srv/notes"), Some(home)),
            "/srv/notes"
        );
        assert_eq!(
            label_relative_to(Path::new("/srv/notes"), None),
            "/srv/notes"
        );
    }
}
