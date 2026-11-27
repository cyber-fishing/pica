//! Real offscreen rendering of the workbench and its recovery safeguards.
//!
//! The executable runs with `cargo test -p pica-ui --test rendering`. Set
//! `PICA_SCREENSHOT_DIR` to keep the workbench, confirmation and recovery PNGs
//! it captures. Every scenario uses a synthetic temporary workspace/store.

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
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use gpui::{
        AnyWindowHandle, AppContext as _, Bounds, Entity, HeadlessAppContext, Pixels, ScrollDelta,
        WindowBounds, WindowOptions, point, px, size,
    };
    use gpui_kit::test::TestWindowExt as _;
    use image::RgbaImage;
    use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction};
    use pica_ui::{SettingsManager, Theme, ThemeChoice, WorkbenchView, components};
    use pica_workspace::{RecoveryDraft, RecoveryStore, WorkspaceConfig, WorkspaceSession};

    const LIGHT: &str = "workbench-light.png";
    const DARK: &str = "workbench-dark.png";
    const NARROW_WIDTH: f32 = 520.0;
    const NARROW_HEIGHT: f32 = 700.0;
    const RECOVERY_DRAFTS: usize = 10;

    pub fn run() {
        let screenshot_directory = std::env::var_os("PICA_SCREENSHOT_DIR").map(PathBuf::from);
        if let Some(directory) = &screenshot_directory {
            std::fs::create_dir_all(directory).expect("create screenshot directory");
        }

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
            SettingsManager::ensure(cx);
            pica_ui::keymap::install(cx);
            set_locale("en", cx);
        });
        let (window, workbench) = cx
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
        render_frames(&mut cx, window);
        let light = cx
            .capture_screenshot(window)
            .expect("real offscreen rendering must be available");
        assert_rendered("light", &light, 1200, 800);

        cx.update(|cx| ThemeChoice::Dark.install(cx));
        render_frames(&mut cx, window);
        let dark = cx
            .capture_screenshot(window)
            .expect("real offscreen rendering must be available");
        assert_rendered("dark", &dark, 1200, 800);
        assert_ne!(
            light.as_raw(),
            dark.as_raw(),
            "the two built-in themes rendered identical pixels"
        );
        save(screenshot_directory.as_deref(), LIGHT, &light);
        save(screenshot_directory.as_deref(), DARK, &dark);

        // The destructive-action scenarios must not autosave their synthetic
        // conflicts. They use the same light theme so only language changes.
        cx.update(|cx| {
            ThemeChoice::Light.install(cx);
            let manager = SettingsManager::ensure(cx);
            manager.update(cx, |manager, cx| {
                let mut settings = manager.settings().clone();
                settings.files.auto_save = pica_settings::AutoSaveMode::Off;
                manager.save(settings, cx).expect("disable autosave");
            });
        });
        for (locale, load_disk_name, recovery_name, settings_name) in [
            (
                "en",
                "load-disk-confirmation-en.png",
                "recovery-center-en.png",
                "settings-conflict-en.png",
            ),
            (
                "zh-CN",
                "load-disk-confirmation-zh-cn.png",
                "recovery-center-zh-cn.png",
                "settings-conflict-zh-cn.png",
            ),
        ] {
            cx.update(|cx| set_locale(locale, cx));
            capture_settings_conflict(
                &mut cx,
                window,
                &workbench,
                locale,
                screenshot_directory.as_deref(),
                settings_name,
            );
            capture_load_disk(
                &mut cx,
                locale,
                screenshot_directory.as_deref(),
                load_disk_name,
            );
            capture_recovery(
                &mut cx,
                locale,
                screenshot_directory.as_deref(),
                recovery_name,
            );
        }

        println!("rendering: light/dark workbench and English/zh-CN recovery safeguards rendered");
    }

    fn set_locale(locale: &'static str, cx: &mut gpui::App) {
        components::set_locale(locale);
        pica_ui::i18n::set_locale(locale, cx);
    }

    fn narrow_window() -> WindowOptions {
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Default::default(),
                size: size(px(NARROW_WIDTH), px(NARROW_HEIGHT)),
            })),
            focus: false,
            show: false,
            ..WindowOptions::default()
        }
    }

    fn open_narrow_workbench(
        cx: &mut HeadlessAppContext,
        root: &Path,
        store: RecoveryStore,
        document: Option<&str>,
    ) -> (AnyWindowHandle, Entity<WorkbenchView>) {
        let root = root.to_path_buf();
        let document = document.map(str::to_owned);
        cx.update(|cx| {
            components::open_window(narrow_window(), cx, move |window, cx| {
                let view = cx.new(|cx| WorkbenchView::new(window, cx));
                view.update(cx, |view, cx| {
                    view.enable_recovery(store, cx);
                    view.open_folder(&root, window, cx).expect("open folder");
                    if !view.layout().sidebar_collapsed {
                        view.toggle_sidebar(window, cx);
                    }
                    if let Some(document) = document {
                        view.open_file_named(&document, window, cx)
                            .expect("open document");
                    }
                });
                view
            })
        })
        .expect("narrow headless workbench")
    }

    fn capture_load_disk(
        cx: &mut HeadlessAppContext,
        locale: &'static str,
        screenshot_directory: Option<&Path>,
        filename: &str,
    ) {
        let fixture = tempfile::tempdir().expect("load-disk fixture");
        let workspace = fixture.path().join("workspace");
        let name = "冲突目录🚀/很长的冲突笔记标题-中文🙂.md";
        let file = workspace.join(name);
        std::fs::create_dir_all(file.parent().expect("document parent")).expect("workspace");
        std::fs::write(&file, "# 原始标题🙂\r\n基础内容\r\n").expect("base document");
        let store = RecoveryStore::new(fixture.path().join("recovery"));
        let (window, view) = open_narrow_workbench(cx, &workspace, store, Some(name));
        let document = view.update(cx, |view, _| {
            view.active_document().expect("active document")
        });
        let model = view.update(cx, |view, _| {
            view.model().cloned().expect("workspace model")
        });
        model.update(cx, |model, cx| {
            model
                .update_document(document, cx, |document| {
                    document.commit(
                        None,
                        &Transaction::new(vec![TextEdit::insert(
                            BufferOffset::ZERO,
                            "本地未保存🙂\r\n第二行🚀\r\n",
                        )]),
                        None,
                        Timestamp::from_millis(1),
                    )
                })
                .expect("open document")
                .expect("edit document");
        });
        std::fs::write(&file, "# 外部磁盘版本🚀\r\n磁盘新内容\r\n").expect("external edit");

        let (expected_cancel, expected_confirm) = match locale {
            "en" => ("Cancel", "Load Disk"),
            "zh-CN" => ("取消", "加载磁盘版本"),
            _ => unreachable!("the harness has two locales"),
        };
        cx.update_window(window, |_, window, cx| {
            view.update(cx, |view, cx| view.refresh_from_disk(window, cx));
            render_frame(window, cx);
            assert!(view.read(cx).has_disk_conflict(document));
            window.click(format!("load-disk-{document:?}"), cx);
            render_frame(window, cx);
            assert!(components::has_dialog(window, cx));
            let cancel = window.find(components::CANCEL_BUTTON);
            let confirm = window.find(components::CONFIRM_BUTTON);
            assert_eq!(cancel.focused(), Some(true), "{locale}: Cancel focus");
            assert_eq!(cancel.label(), Some(expected_cancel));
            assert_eq!(confirm.label(), Some(expected_confirm));
            assert_inside(locale, cancel.bounds());
            assert_inside(locale, confirm.bounds());
        })
        .expect("open and inspect Load Disk confirmation");
        cx.advance_clock(std::time::Duration::from_millis(600));
        render_frames(cx, window);
        let confirm_bounds = cx
            .update_window(window, |_, window, _| {
                let confirm = window.find(components::CONFIRM_BUTTON);
                assert_eq!(
                    window.find(components::CANCEL_BUTTON).focused(),
                    Some(true),
                    "{locale}: Cancel remains focused after the opening transition"
                );
                assert_inside(locale, confirm.bounds());
                confirm.bounds()
            })
            .expect("settled Load Disk confirmation bounds");
        let image = cx
            .capture_screenshot(window)
            .expect("capture Load Disk confirmation");
        assert_rendered(locale, &image, NARROW_WIDTH as u32, NARROW_HEIGHT as u32);
        save(screenshot_directory, filename, &image);
        assert_region_has_detail("Load Disk confirmation", &image, confirm_bounds);
        assert_danger_pixels(locale, &image, confirm_bounds);
    }

    fn capture_settings_conflict(
        cx: &mut HeadlessAppContext,
        window: AnyWindowHandle,
        workbench: &Entity<WorkbenchView>,
        locale: &'static str,
        screenshot_directory: Option<&Path>,
        filename: &str,
    ) {
        cx.update_window(window, |_, window, cx| {
            workbench.update(cx, |workbench, cx| {
                workbench.open_settings(window, cx);
                let panel = workbench.settings().clone();
                let input = panel.read(cx).font_size().clone();
                let local = workbench
                    .settings_manager()
                    .read(cx)
                    .settings()
                    .typography
                    .font_size
                    + 2.0;
                input.update(cx, |input, cx| {
                    input.set_text(local.to_string(), window, cx);
                });
            });
        })
        .expect("edit the local settings draft");
        cx.run_until_parked();
        cx.update_window(window, |_, _window, cx| {
            workbench.update(cx, |workbench, cx| {
                let mut committed = workbench.settings_manager().read(cx).settings().clone();
                committed.typography.font_size += 1.0;
                workbench.settings_manager().update(cx, |manager, cx| {
                    manager.save(committed, cx).expect("external settings save");
                });
            });
        })
        .expect("commit a conflicting settings value");
        cx.run_until_parked();
        assert!(
            workbench.read_with(cx, |workbench, app| {
                workbench.settings().read(app).has_conflict()
            }),
            "{locale}: conflict state"
        );
        render_frames(cx, window);
        cx.run_until_parked();
        render_frames(cx, window);
        let image = cx
            .capture_screenshot(window)
            .expect("capture localized settings conflict");
        save(screenshot_directory, filename, &image);
        let warning = cx
            .update_window(window, |_, window, cx| {
                assert!(
                    workbench.read(cx).settings().read(cx).has_conflict(),
                    "{locale}: rendered conflict state"
                );
                let warning = window.find("settings-conflict");
                assert!(warning.visible(), "{locale}: warning is visible");
                warning.bounds()
            })
            .expect("locate localized settings conflict");
        assert_inside_window(locale, warning, 1200.0, 800.0);
        assert_rendered(locale, &image, 1200, 800);
        assert_region_has_detail_in_window("settings conflict", &image, warning, 1200.0);

        cx.update_window(window, |_, window, cx| {
            workbench.update(cx, |workbench, cx| {
                workbench.settings().update(cx, |panel, cx| {
                    panel.reload(window, cx);
                });
                workbench.close_settings(window, cx);
            });
        })
        .expect("reset settings after conflict capture");
    }

    fn capture_recovery(
        cx: &mut HeadlessAppContext,
        locale: &'static str,
        screenshot_directory: Option<&Path>,
        filename: &str,
    ) {
        let fixture = tempfile::tempdir().expect("recovery fixture");
        let workspace = fixture.path().join("workspace");
        std::fs::create_dir(&workspace).expect("workspace");
        let store = RecoveryStore::new(fixture.path().join("recovery"));
        let entries = seed_recovery(&workspace, &store);
        let (window, view) = open_narrow_workbench(cx, &workspace, store.clone(), None);
        cx.run_until_parked();
        assert_eq!(
            view.update(cx, |view, _| view.recovery_drafts().len()),
            RECOVERY_DRAFTS
        );
        let stored = store.scan().expect("stored drafts").drafts;
        assert_eq!(stored.len(), RECOVERY_DRAFTS);
        assert!(stored.iter().all(|draft| {
            draft.content.contains("\r\n")
                && draft.content.contains('🙂')
                && draft.content.contains('🚀')
                && draft.content.contains("未保存")
        }));

        let (expected_restore, expected_discard) = match locale {
            "en" => ("Restore", "Discard"),
            "zh-CN" => ("恢复", "放弃"),
            _ => unreachable!("the harness has two locales"),
        };
        let (before, viewport) = cx
            .update_window(window, |_, window, cx| {
                render_frame(window, cx);
                let viewport = window.find("recovery-drafts").bounds();
                assert_inside(locale, viewport);
                for (index, (path, _)) in entries.iter().enumerate() {
                    assert_eq!(
                        window.find(("recovery-path", index)).label(),
                        Some(path.as_str()),
                        "the full long path remains accessible"
                    );
                }
                let tenth = window.find(("restore-recovery", RECOVERY_DRAFTS - 1));
                assert_eq!(tenth.label(), Some(expected_restore));
                assert_eq!(
                    window
                        .find(("discard-recovery", RECOVERY_DRAFTS - 1))
                        .label(),
                    Some(expected_discard)
                );
                (tenth.bounds(), viewport)
            })
            .expect("inspect recovery center before scrolling");
        assert!(
            before.origin.y >= viewport.origin.y + viewport.size.height,
            "{locale}: ten drafts must overflow the bounded recovery viewport"
        );

        let tenth_bounds = cx
            .update_window(window, |_, window, cx| {
                window.scroll(
                    "recovery-drafts",
                    ScrollDelta::Pixels(point(px(0.0), px(-4000.0))),
                    cx,
                );
                render_frame(window, cx);
                let tenth = window.find(("restore-recovery", RECOVERY_DRAFTS - 1));
                assert!(tenth.visible(), "{locale}: the tenth draft is reachable");
                assert_inside(locale, tenth.bounds());
                assert!(
                    tenth.bounds().origin.y < before.origin.y,
                    "{locale}: the recovery viewport actually scrolled"
                );
                assert!(
                    !window.find(("restore-recovery", 0usize)).visible(),
                    "{locale}: scrolling reveals entries beyond the initial viewport"
                );
                tenth.bounds()
            })
            .expect("scroll recovery center to the tenth draft");
        render_frames(cx, window);
        let image = cx
            .capture_screenshot(window)
            .expect("capture scrolled recovery center");
        assert_rendered(locale, &image, NARROW_WIDTH as u32, NARROW_HEIGHT as u32);
        assert_region_has_detail("tenth recovery draft", &image, tenth_bounds);
        assert_region_has_detail("scrollable recovery viewport", &image, viewport);
        save(screenshot_directory, filename, &image);
    }

    fn seed_recovery(workspace: &Path, store: &RecoveryStore) -> Vec<(String, String)> {
        let entries: Vec<(String, String)> = (0..RECOVERY_DRAFTS)
            .map(|index| {
                (
                    format!(
                        "恢复中心🚀/第{index:02}篇-非常非常长的崩溃恢复草稿路径-中文🙂🚀-窄窗口省略号.md"
                    ),
                    format!(
                        "第{index:02}份未保存草稿🙂\r\n第二行中文与emoji🚀🦀\r\n第三行验证CRLF\r\n"
                    ),
                )
            })
            .collect();
        let mut session =
            WorkspaceSession::open(workspace, WorkspaceConfig::default()).expect("open workspace");
        for (index, (name, preview)) in entries.iter().enumerate() {
            let file = workspace.join(name);
            std::fs::create_dir_all(file.parent().expect("draft parent")).expect("draft directory");
            std::fs::write(&file, format!("# 基础文档{index:02}🙂\r\n原始行\r\n"))
                .expect("base draft document");
            let path = session.resolve(name).expect("resolve draft");
            let document = session.open_document(&path).expect("open draft document");
            session
                .document_mut(document)
                .expect("draft document")
                .commit(
                    None,
                    &Transaction::new(vec![TextEdit::insert(BufferOffset::ZERO, preview.as_str())]),
                    None,
                    Timestamp::from_millis(index as u64 + 1),
                )
                .expect("edit draft");
            let draft =
                RecoveryDraft::capture(&session, document, 1_700_000_000_000 + index as u64)
                    .expect("capture draft")
                    .expect("dirty draft");
            store.save(&draft).expect("save synthetic draft");
        }
        entries
    }

    fn render_frame(window: &mut gpui::Window, cx: &mut gpui::App) {
        window.render_frame(cx);
    }

    fn render_frames(cx: &mut HeadlessAppContext, window: AnyWindowHandle) {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
        })
        .expect("render headless workbench");
    }

    fn save(directory: Option<&Path>, name: &str, image: &RgbaImage) {
        if let Some(directory) = directory {
            image
                .save(directory.join(name))
                .expect("save rendering screenshot");
        }
    }

    fn assert_inside(label: &str, bounds: Bounds<Pixels>) {
        assert_inside_window(label, bounds, NARROW_WIDTH, NARROW_HEIGHT);
    }

    fn assert_inside_window(label: &str, bounds: Bounds<Pixels>, width: f32, height: f32) {
        assert!(bounds.origin.x >= px(0.0), "{label}: negative x origin");
        assert!(bounds.origin.y >= px(0.0), "{label}: negative y origin");
        assert!(
            bounds.origin.x + bounds.size.width <= px(width),
            "{label}: content exceeds the window horizontally: {bounds:?}"
        );
        assert!(
            bounds.origin.y + bounds.size.height <= px(height),
            "{label}: content exceeds the window vertically: {bounds:?}"
        );
    }

    fn device_region(
        image: &RgbaImage,
        bounds: Bounds<Pixels>,
    ) -> (std::ops::Range<u32>, std::ops::Range<u32>) {
        device_region_in_window(image, bounds, NARROW_WIDTH)
    }

    fn device_region_in_window(
        image: &RgbaImage,
        bounds: Bounds<Pixels>,
        logical_width: f32,
    ) -> (std::ops::Range<u32>, std::ops::Range<u32>) {
        let scale = image.width() as f32 / logical_width;
        let clamp = |value: f32, limit: u32| (value.max(0.0).round() as u32).min(limit);
        let left = clamp(f32::from(bounds.origin.x) * scale, image.width());
        let top = clamp(f32::from(bounds.origin.y) * scale, image.height());
        let right = clamp(
            f32::from(bounds.origin.x + bounds.size.width) * scale,
            image.width(),
        );
        let bottom = clamp(
            f32::from(bounds.origin.y + bounds.size.height) * scale,
            image.height(),
        );
        assert!(
            left < right && top < bottom,
            "empty device region {bounds:?}"
        );
        (left..right, top..bottom)
    }

    fn assert_region_has_detail(label: &str, image: &RgbaImage, bounds: Bounds<Pixels>) {
        assert_region_has_detail_in_window(label, image, bounds, NARROW_WIDTH);
    }

    fn assert_region_has_detail_in_window(
        label: &str,
        image: &RgbaImage,
        bounds: Bounds<Pixels>,
        logical_width: f32,
    ) {
        let (xs, ys) = device_region_in_window(image, bounds, logical_width);
        let colours: HashSet<_> = ys
            .flat_map(|y| xs.clone().map(move |x| (x, y)))
            .map(|(x, y)| {
                let pixel = image.get_pixel(x, y);
                (pixel[0], pixel[1], pixel[2], pixel[3])
            })
            .collect();
        assert!(
            colours.len() > 4,
            "{label}: expected text/control detail, found {} colours",
            colours.len()
        );
    }

    fn assert_danger_pixels(label: &str, image: &RgbaImage, bounds: Bounds<Pixels>) {
        let (xs, ys) = device_region(image, bounds);
        let area = xs.len() * ys.len();
        let centre = image.get_pixel((xs.start + xs.end) / 2, (ys.start + ys.end) / 2);
        let red_dominant = ys
            .flat_map(|y| xs.clone().map(move |x| (x, y)))
            .filter(|&(x, y)| {
                let pixel = image.get_pixel(x, y);
                let red = i16::from(pixel[0]);
                red - i16::from(pixel[1]) >= 12 && red - i16::from(pixel[2]) >= 12
            })
            .count();
        assert!(
            red_dominant > area / 8,
            "{label}: the confirmation button lacks a danger fill ({red_dominant}/{area} red pixels, bounds {bounds:?}, centre {centre:?})"
        );
    }

    fn assert_rendered(label: &str, image: &RgbaImage, width: u32, height: u32) {
        assert!(
            image.width() >= width,
            "{label} is narrower than the window"
        );
        assert!(
            image.height() >= height,
            "{label} is shorter than the window"
        );
        let colours: HashSet<_> = image
            .pixels()
            .map(|pixel| (pixel[0], pixel[1], pixel[2], pixel[3]))
            .collect();
        assert!(
            colours.len() > 64,
            "{label} rendered a nearly uniform image"
        );
        assert!(
            image.pixels().any(|pixel| pixel[3] == 255),
            "{label} rendered no opaque pixels"
        );
    }
}
