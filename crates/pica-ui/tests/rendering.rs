//! Real offscreen rendering of the workbench in both built-in themes.
//!
//! The executable runs with `cargo test -p pica-ui --test rendering`. Set
//! `PICA_SCREENSHOT_DIR` to keep the light and dark PNGs it captures.

#![allow(
    clippy::expect_used,
    reason = "this standalone rendering harness fails fast when its synthetic workspace or renderer is unavailable"
)]

fn main() {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    rendering::run();
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    println!("rendering: skipped; GPUI has no headless renderer on this platform");
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod rendering {
    use std::collections::HashSet;
    use std::path::PathBuf;
    use std::sync::Arc;

    use gpui::{
        AppContext as _, Bounds, HeadlessAppContext, WindowBounds, WindowOptions, px, size,
    };
    use gpui_kit::test::TestWindowExt as _;
    use image::RgbaImage;
    use pica_settings::SettingsStore;
    use pica_ui::{SettingsManager, Theme, ThemeChoice, WorkbenchView, components};

    const LIGHT: &str = "workbench-light.png";
    const DARK: &str = "workbench-dark.png";

    pub fn run() {
        let workspace = tempfile::tempdir().expect("screenshot workspace");
        std::fs::create_dir_all(workspace.path().join("notes")).expect("notes");
        std::fs::write(
            workspace.path().join("notes/界面.md"),
            "# 工作台 Workbench\n\n中文、English and 🙂 share one font stack.\n\n- [x] Activity bar\n- [x] Icon tabs\n- [ ] Visual review\n\n| 面板 | 状态 |\n|---|---|\n| Files | ready |\n| Search | ready |\n",
        )
        .expect("sample note");
        std::fs::write(
            workspace.path().join("release.md"),
            "# Release Notes\n\nCross-platform chrome uses semantic tokens in both themes.\n",
        )
        .expect("release note");
        let root = workspace.path().to_path_buf();
        let mut cx = HeadlessAppContext::with_platform(
            gpui_kit::platform::current_platform(true).text_system(),
            Arc::new(components::Assets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(|cx| {
            Theme::light().install(cx);
            components::init(cx);
            SettingsManager::install(SettingsStore::in_memory(), cx);
            pica_ui::keymap::install(cx);
        });
        let (window, _) = cx
            .update(|cx| {
                components::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds {
                            origin: Default::default(),
                            size: size(px(1200.0), px(800.0)),
                        })),
                        focus: false,
                        show: false,
                        ..WindowOptions::default()
                    },
                    cx,
                    |window, cx| {
                        let view = cx.new(|cx| WorkbenchView::new(window, cx));
                        view.update(cx, |view, cx| {
                            view.open_folder(&root, window, cx).expect("open folder");
                            view.open_named("notes/界面.md", window, cx).expect("note");
                            view.open_named("release.md", window, cx).expect("release");
                        });
                        view
                    },
                )
            })
            .expect("headless workbench window");
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
        })
        .expect("render workbench");
        let light = cx
            .capture_screenshot(window)
            .expect("real offscreen rendering must be available");
        assert_rendered("light", &light);

        cx.update(|cx| ThemeChoice::Dark.install(cx));
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
        })
        .expect("render dark workbench");
        let dark = cx
            .capture_screenshot(window)
            .expect("real offscreen rendering must be available");
        assert_rendered("dark", &dark);
        assert_ne!(
            light.as_raw(),
            dark.as_raw(),
            "the two built-in themes rendered identical pixels"
        );

        if let Some(directory) = std::env::var_os("PICA_SCREENSHOT_DIR") {
            let directory = PathBuf::from(directory);
            std::fs::create_dir_all(&directory).expect("create screenshot directory");
            light
                .save(directory.join(LIGHT))
                .expect("save light screenshot");
            dark.save(directory.join(DARK))
                .expect("save dark screenshot");
        }
        println!("rendering: light and dark workbench screenshots rendered");
    }

    fn assert_rendered(theme: &str, image: &RgbaImage) {
        assert!(image.width() >= 1200, "{theme} is narrower than the window");
        assert!(image.height() >= 800, "{theme} is shorter than the window");
        let colours: HashSet<_> = image
            .pixels()
            .map(|pixel| (pixel[0], pixel[1], pixel[2], pixel[3]))
            .collect();
        assert!(
            colours.len() > 64,
            "{theme} rendered a nearly uniform image"
        );
        assert!(
            image.pixels().any(|pixel| pixel[3] == 255),
            "{theme} rendered no opaque pixels"
        );
    }
}
