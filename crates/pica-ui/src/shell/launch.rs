//! Starting the application: resolving the command-line target, installing
//! the theme, keys and menus, and opening the workbench window.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{App, AppContext, Bounds, Global, WindowBounds, WindowOptions, px, size};
use pica_settings::SettingsStore;

use super::{ShellError, WorkbenchView};
use crate::components;
use crate::keymap;
use crate::settings::SettingsManager;
use crate::theme::Theme;

/// Which built-in theme to start with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemeChoice {
    /// The light theme.
    #[default]
    Light,
    /// The dark theme.
    Dark,
}

impl ThemeChoice {
    /// Reads a `PICA_THEME` value: `dark` (any case) selects the dark theme,
    /// everything else, including no value, the light one.
    #[must_use]
    pub fn from_setting(value: Option<&str>) -> Self {
        match value {
            Some(value) if value.eq_ignore_ascii_case("dark") => Self::Dark,
            _ => Self::Light,
        }
    }

    /// A fresh semantic token set for this built-in choice.
    #[must_use]
    pub fn theme(self) -> Theme {
        match self {
            Self::Light => Theme::light(),
            Self::Dark => Theme::dark(),
        }
    }

    /// The value used by `PICA_THEME` and by the future persisted settings.
    #[must_use]
    pub const fn as_setting(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    /// The other built-in theme.
    #[must_use]
    pub const fn toggled(self) -> Self {
        match self {
            Self::Light => Self::Dark,
            Self::Dark => Self::Light,
        }
    }

    /// The selected built-in theme, defaulting to light before installation.
    #[must_use]
    pub fn current(cx: &App) -> Self {
        cx.try_global::<Self>().copied().unwrap_or_default()
    }

    /// Installs the semantic tokens and selection, then refreshes every open
    /// window so all chrome and canvases observe the same theme epoch.
    pub fn install(self, cx: &mut App) {
        self.theme().install(cx);
        cx.set_global(self);
        cx.refresh_windows();
    }

    /// Switches every open window between Light and Dark and returns the new
    /// selection for the settings layer to persist later.
    pub fn toggle(cx: &mut App) -> Self {
        let choice = Self::current(cx).toggled();
        choice.install(cx);
        choice
    }
}

impl Global for ThemeChoice {}

/// What the command line asks to open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchTarget {
    /// The workspace root.
    pub root: PathBuf,
    /// The file to open in it, relative to `root`.
    pub file: Option<String>,
}

/// Resolves the optional command-line path: a folder becomes the workspace; a
/// file opens its parent folder as the workspace and the file in it.
///
/// # Errors
///
/// Returns [`ShellError::Path`] when the path does not exist or cannot be
/// expressed as a workspace.
pub fn resolve_target(arg: Option<&Path>) -> Result<Option<LaunchTarget>, ShellError> {
    let Some(arg) = arg else { return Ok(None) };
    let bad = |reason: String| ShellError::Path {
        path: arg.to_path_buf(),
        reason,
    };
    let path = arg.canonicalize().map_err(|error| bad(error.to_string()))?;
    if path.is_dir() {
        return Ok(Some(LaunchTarget {
            root: path,
            file: None,
        }));
    }
    let root = path
        .parent()
        .ok_or_else(|| bad("it has no parent folder".to_owned()))?
        .to_path_buf();
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| bad("its name is not valid UTF-8".to_owned()))?
        .to_owned();
    Ok(Some(LaunchTarget {
        root,
        file: Some(name),
    }))
}

/// Runs the application until the last window closes, using the loaded user
/// settings for every window. Environment theme selection is handled by the
/// desktop entry point before the store is passed here.
///
/// # Errors
///
/// Returns the first error that kept the requested folder or file from
/// opening; the window then still shows the empty state.
pub fn launch(arg: Option<&Path>, store: SettingsStore) -> Result<(), ShellError> {
    let target = resolve_target(arg)?;
    let failure: Rc<RefCell<Option<ShellError>>> = Rc::new(RefCell::new(None));
    let sink = Rc::clone(&failure);
    components::application().run(move |cx: &mut App| {
        components::init(cx);
        SettingsManager::install(store, cx);
        keymap::install(cx);
        // The workbench handles `Quit` itself (it asks about unsaved work);
        // this is the fallback when no workbench has focus.
        cx.on_action(|_: &keymap::Quit, cx| cx.quit());
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(1200.0), px(800.0)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..WindowOptions::default()
        };
        let opened = components::open_window(options, cx, |window, cx| {
            let view = cx.new(|cx| WorkbenchView::new(window, cx));
            if let Some(target) = &target {
                let result = view.update(cx, |view, cx| {
                    view.open_folder(&target.root, window, cx)?;
                    match &target.file {
                        Some(file) => view.open_file_named(file, window, cx).map(|_| ()),
                        None => Ok(()),
                    }
                });
                if let Err(error) = result {
                    view.update(cx, |view, cx| view.report(error.to_string(), cx));
                    *sink.borrow_mut() = Some(error);
                }
            }
            view
        });
        if let Err(error) = opened {
            eprintln!("cannot open a window: {error}");
            cx.quit();
        }
        cx.activate(true);
    });
    match failure.take() {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_argument_means_the_empty_state() {
        assert_eq!(resolve_target(None).expect("no error"), None);
    }

    #[test]
    fn a_folder_becomes_the_workspace() {
        let dir = tempfile::tempdir().expect("temp dir");
        let target = resolve_target(Some(dir.path()))
            .expect("resolved")
            .expect("some");
        assert_eq!(target.root, dir.path().canonicalize().expect("canonical"));
        assert_eq!(target.file, None);
    }

    #[test]
    fn a_file_opens_its_parent_folder_and_itself() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("笔记 1.md");
        std::fs::write(&file, "# hi").expect("write");
        let target = resolve_target(Some(&file))
            .expect("resolved")
            .expect("some");
        assert_eq!(target.root, dir.path().canonicalize().expect("canonical"));
        assert_eq!(target.file.as_deref(), Some("笔记 1.md"));
    }

    #[test]
    fn a_missing_path_is_an_error() {
        let dir = tempfile::tempdir().expect("temp dir");
        let error = resolve_target(Some(&dir.path().join("nope"))).expect_err("missing");
        assert!(matches!(error, ShellError::Path { .. }));
    }

    #[test]
    fn the_theme_setting_is_case_insensitive_and_defaults_to_light() {
        assert_eq!(ThemeChoice::from_setting(Some("Dark")), ThemeChoice::Dark);
        assert_eq!(ThemeChoice::from_setting(Some("light")), ThemeChoice::Light);
        assert_eq!(ThemeChoice::from_setting(Some("???")), ThemeChoice::Light);
        assert_eq!(ThemeChoice::from_setting(None), ThemeChoice::Light);
        assert_eq!(ThemeChoice::Dark.as_setting(), "dark");
        assert_eq!(ThemeChoice::Light.as_setting(), "light");
        assert_eq!(ThemeChoice::Light.toggled(), ThemeChoice::Dark);
        assert_eq!(ThemeChoice::Dark.toggled(), ThemeChoice::Light);
    }
}
