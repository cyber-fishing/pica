//! Live, isolated Design System Gallery (`pica-desktop --components`).
//!
//! Launches a zero-disk, zero-IPC, single-window showcase of Pica's canonical
//! theme tokens, 5-tier elevation ladder, interactive buttons/switches,
//! callouts, editorial diffs, and toast surfaces in Light, Dark, or Dual
//! side-by-side mode so design regressions and cursor/a11y bugs can be audited
//! directly in Rune (and Headless `layout_audit`).

mod sections;

use pica_settings::AccentPalette;
use rune::{App, AppSpec, Cursor, Cx, El, col, row, text};

use crate::theme::WorkbenchTheme;
use crate::ui_kit::{Tone, action_chip};

/// Theme presentation mode for the live gallery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GalleryThemeMode {
    Light,
    Dark,
    Dual,
}

/// Self-contained state of the isolated `--components` showcase window.
#[derive(Clone, Debug)]
pub(crate) struct ComponentGalleryState {
    pub mode: GalleryThemeMode,
    pub accent: AccentPalette,
    pub switch_on: bool,
    pub switch_off: bool,
    pub active_chip: usize,
}

impl Default for ComponentGalleryState {
    fn default() -> Self {
        Self {
            mode: GalleryThemeMode::Dual,
            accent: AccentPalette::Indigo,
            switch_on: true,
            switch_off: false,
            active_chip: 0,
        }
    }
}

/// Builds a Rune [`App`] for the isolated `--components` design system gallery.
#[must_use]
pub(crate) fn gallery_app() -> App<ComponentGalleryState> {
    App::new(AppSpec::new(
        "Pica Components Gallery",
        (1240.0, 820.0),
        ComponentGalleryState::default,
        gallery_view,
    ))
}

/// Launches the isolated `--components` showcase window without touching user
/// profile files or single-instance IPC sockets.
pub(crate) fn run_gallery(rune_args: Vec<String>) -> Result<(), String> {
    gallery_app()
        .args(rune_args)
        .try_run()
        .map_err(|err| format!("Pica components gallery failed: {err}"))
}

fn gallery_view(state: &ComponentGalleryState, cx: &mut Cx<ComponentGalleryState>) -> El {
    cx.disabled_cursor(Cursor::NotAllowed);
    let chrome_dark = match state.mode {
        GalleryThemeMode::Light => false,
        GalleryThemeMode::Dark => true,
        GalleryThemeMode::Dual => cx.system_dark(),
    };
    let chrome_theme = WorkbenchTheme::with_accent(chrome_dark, state.accent);

    let mode_strip = row()
        .key("gallery-mode-bar")
        .items_center()
        .gap(6.0)
        .child(action_chip(
            "gallery-mode-light",
            "Light",
            Tone::Subtle,
            state.mode == GalleryThemeMode::Light,
            false,
            chrome_theme,
            |s: &mut ComponentGalleryState| s.mode = GalleryThemeMode::Light,
        ))
        .child(action_chip(
            "gallery-mode-dark",
            "Dark",
            Tone::Subtle,
            state.mode == GalleryThemeMode::Dark,
            false,
            chrome_theme,
            |s: &mut ComponentGalleryState| s.mode = GalleryThemeMode::Dark,
        ))
        .child(action_chip(
            "gallery-mode-dual",
            "Dual",
            Tone::Subtle,
            state.mode == GalleryThemeMode::Dual,
            false,
            chrome_theme,
            |s: &mut ComponentGalleryState| s.mode = GalleryThemeMode::Dual,
        ));

    let mut accent_strip = row().key("gallery-accent-bar").items_center().gap(4.0);
    for (label, palette) in [
        ("Indigo", AccentPalette::Indigo),
        ("Amber", AccentPalette::Amber),
        ("Coral", AccentPalette::Coral),
        ("Violet", AccentPalette::Violet),
        ("Cyan", AccentPalette::Cyan),
        ("Graphite", AccentPalette::Graphite),
    ] {
        accent_strip = accent_strip.child(action_chip(
            format!("gallery-accent-{}", palette.slug()),
            label,
            Tone::Neutral,
            state.accent == palette,
            false,
            chrome_theme,
            move |s: &mut ComponentGalleryState| s.accent = palette,
        ));
    }

    let topbar = row()
        .key("gallery-topbar")
        .w_full()
        .min_w(0.0)
        .px(16.0)
        .py(10.0)
        .gap(12.0)
        .items_center()
        .justify_between()
        .flex_wrap()
        .fill(chrome_theme.paper)
        .border_sides([0.0, 0.0, 1.0, 0.0], chrome_theme.rule)
        .child(
            text("Pica Design System")
                .font(chrome_theme.heading_md)
                .color(chrome_theme.ink),
        )
        .child(
            row()
                .items_center()
                .gap(12.0)
                .flex_wrap()
                .child(mode_strip)
                .child(accent_strip),
        );

    let body =
        match state.mode {
            GalleryThemeMode::Light => sections::render_theme_column(
                "light",
                state,
                WorkbenchTheme::with_accent(false, state.accent),
            ),
            GalleryThemeMode::Dark => sections::render_theme_column(
                "dark",
                state,
                WorkbenchTheme::with_accent(true, state.accent),
            ),
            GalleryThemeMode::Dual => {
                row()
                    .key("gallery-dual-row")
                    .w_full()
                    .min_w(0.0)
                    .grow(1.0)
                    .items_start()
                    .child(col().grow(1.0).shrink().min_w(0.0).child(
                        sections::render_theme_column(
                            "light",
                            state,
                            WorkbenchTheme::with_accent(false, state.accent),
                        ),
                    ))
                    .child(
                        col()
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .border_sides([0.0, 0.0, 0.0, 1.0], chrome_theme.rule)
                            .child(sections::render_theme_column(
                                "dark",
                                state,
                                WorkbenchTheme::with_accent(true, state.accent),
                            )),
                    )
            }
        };

    let kit = chrome_theme.kit();
    let scroll_pane = kit.scroll_bar(
        col()
            .key("gallery-scroll")
            .w_full()
            .min_w(0.0)
            .grow(1.0)
            .scroll(rune::ScrollSpec::default())
            .child(body),
    );
    col()
        .key("gallery-root")
        .w_full()
        .h_full()
        .fill(chrome_theme.canvas)
        .child(topbar)
        .child(scroll_pane)
}
