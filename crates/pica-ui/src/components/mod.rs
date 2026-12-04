//! Pica's chrome component layer: buttons, icons, dialogs, menus, tooltips,
//! fields, toggles, selects, toasts, and the shared list rows, badges,
//! section headers, empty states and activity bar the panels are built from.
//!
//! The controls are built on `gpui-component` (pulled in through `gpui-kit`,
//! see `docs/adr/0001-ui-component-layer.zh-CN.md`), but this module is the
//! only place in the crate that names it. Feature code (`shell`, `sidebar`,
//! `settings`, `findbar`) builds chrome from the Pica types re-exported here,
//! so the dependency can be upgraded or replaced behind one boundary, and the
//! boundary is enforced by `tests/component_boundary.rs` and `clippy.toml`.
//!
//! The layer is chrome only. The document body is painted by the single
//! [`EditorView`](crate::EditorView) and its `EditorCanvasElement`; nothing
//! here renders, parses or highlights Markdown (invariants 3 and 6).
//!
//! Every control reads its colours, radii and type sizes from the installed
//! [`Theme`](crate::Theme): [`sync_theme`] derives the component theme from it
//! whenever a theme is installed. Every user-visible default string comes
//! from [`UiStrings`].

mod assets;
mod avatar;
mod button;
mod content_dialog;
mod dialog;
mod icon;
mod input;
mod menu;
mod palette;
mod preview_menu;
mod primitives;
mod resizable;
mod select;
mod slider;
mod strings;
mod theme;
mod toast;
mod toggle;
mod tooltip;
#[cfg(not(target_os = "macos"))]
mod window_menu;

use gpui::{AnyWindowHandle, App, Entity, Render, Result, Window, WindowOptions};
#[cfg(test)]
pub(crate) use gpui_kit::test::{TestQueryExt, TestWindowExt};

pub use assets::Assets;
/// The locale the component library formats its own strings in. `pica_ui::i18n`
/// sets it together with Pica's locale, which is the same process-global.
pub fn set_locale(locale: &str) {
    gpui_kit::component::set_locale(locale);
}
pub use button::{Button, ButtonKind, ControlSize, icon_button};
pub use content_dialog::open_content_dialog;
pub(crate) use content_dialog::{open_guarded_content_dialog, open_sized_content_dialog};
pub(crate) use dialog::PromptDecision;
pub use dialog::{
    CANCEL_BUTTON, CONFIRM_BUTTON, ConfirmDialog, EXTRA_BUTTON, PromptDialog, close_dialog,
    has_dialog,
};
pub use icon::{Icon, IconElement};
#[cfg(test)]
pub(crate) use input::test_input;
pub use input::{NumberInput, NumberInputEvent, TextInput, TextInputEvent};
pub use menu::{ContextMenuExt, Menu};
pub use palette::Palette;
pub(crate) use palette::{PaletteSelection, palette_match_text};
pub(crate) use preview_menu::{PreviewMenuItem, preview_menu};
pub use primitives::{ActivityBar, BadgeTone, CountBadge, EmptyState, ListRow, SectionHeader};
pub(crate) use primitives::{focused_test_target, progress_bar, test_target};
pub use resizable::{
    ResizableGroup, ResizablePanelEvent, ResizableState, h_resizable, resizable_panel, v_resizable,
};
pub use select::{Select, SelectEvent};
pub use slider::{Slider, SliderEvent};
pub use strings::UiStrings;
pub use theme::sync_theme;
pub use toast::{ToastKind, clear_toasts, toast, toast_count, toast_with_action};
pub(crate) use toast::{hide_hint, show_hint};
pub use toggle::{Checkbox, SegmentedControl, Switch};
pub use tooltip::tooltip;

/// The root view every Pica window must have so dialogs, menus, tooltips and
/// toasts have a layer to draw in. Build it with [`window_root`].
pub type WindowRoot = gpui_kit::base::Root;

/// The platform application with Pica's assets registered.
#[must_use]
pub fn application() -> gpui::Application {
    gpui_kit::application().with_assets(Assets)
}

/// Initialises the component layer and derives its theme from the installed
/// Pica theme (or the light theme). Call once, before opening windows.
pub fn init(cx: &mut App) {
    gpui_kit::init(cx);
    #[cfg(not(target_os = "macos"))]
    window_menu::init(cx);
    UiStrings::install_default(cx);
    sync_theme(&crate::Theme::current(cx), cx);
}

/// Reloads in-window menus after the shared application menu data changes.
#[cfg(not(target_os = "macos"))]
pub(crate) fn reload_window_menus(cx: &mut App) {
    window_menu::reload(cx);
}

/// Native menus already reflect application menu changes on macOS.
#[cfg(target_os = "macos")]
pub(crate) fn reload_window_menus(_: &mut App) {}

/// Opens a window whose root is a [`WindowRoot`] around the view `build`
/// returns, and gives back the view.
///
/// # Errors
///
/// Returns the platform's error when the window cannot be opened.
pub fn open_window<V: Render>(
    options: WindowOptions,
    cx: &mut App,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V>,
) -> Result<(AnyWindowHandle, Entity<V>)> {
    gpui_kit::open_window(options, cx, build)
}

/// Wraps `view` in the [`WindowRoot`] a window needs; for windows opened by
/// hand, such as test windows.
pub fn window_root<V: Render>(
    view: Entity<V>,
    window: &mut Window,
    cx: &mut gpui::Context<WindowRoot>,
) -> WindowRoot {
    WindowRoot::new(view, window, cx)
}
