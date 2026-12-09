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
        AnyWindowHandle, AppContext as _, Bounds, Entity, HeadlessAppContext,
        InteractiveElement as _, ParentElement as _, Pixels, Render, ScrollDelta, Styled as _,
        WindowBounds, WindowOptions, div, point, px, size,
    };
    use gpui_kit::test::{TestQueryExt as _, TestSupportExt as _, TestWindowExt as _};
    use image::RgbaImage;
    use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction};
    use pica_ui::settings::SettingsSection;
    use pica_ui::{
        NoticeDraft, NoticeKind, NoticeSeverity, SettingsManager, Theme, ThemeChoice,
        WorkbenchView, components,
    };
    use pica_workspace::{RecoveryDraft, RecoveryStore, WorkspaceConfig, WorkspaceSession};

    const LIGHT: &str = "workbench-light.png";
    const DARK: &str = "workbench-dark.png";
    const NARROW_WIDTH: f32 = 520.0;
    const NARROW_HEIGHT: f32 = 700.0;
    const RECOVERY_DRAFTS: usize = 10;
    const ACCESSIBILITY_TOOLTIP: &str = "目录🚀/非常长的中文路径/search-result🙂.md:12";

    /// Real chrome components in every state whose text contrast is audited.
    struct AccessibilityView {
        placeholder: Entity<components::TextInput>,
    }

    impl AccessibilityView {
        fn new(window: &mut gpui::Window, cx: &mut gpui::Context<Self>) -> Self {
            let placeholder = cx.new(|cx| {
                let mut input = components::TextInput::new(window, cx);
                input.set_placeholder(pica_ui::i18n::tr("settings.search_placeholder"), window, cx);
                input
            });
            Self { placeholder }
        }
    }

    impl Render for AccessibilityView {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            let theme = Theme::current(cx);
            let shell = theme.shell;
            let search_summary = pica_ui::i18n::text(
                "search.summary",
                &[
                    ("hits".to_owned(), "12".to_owned()),
                    ("more".to_owned(), String::new()),
                    ("files".to_owned(), "3".to_owned()),
                ],
                "12 results in 3 files",
            );
            div()
                .size_full()
                .flex()
                .flex_col()
                .gap(px(shell.space_md))
                .p(px(shell.space_xl))
                .bg(theme.editor_background)
                .text_color(shell.text)
                .child(
                    div()
                        .text_size(px(shell.ui_font_size_title))
                        .child(pica_ui::i18n::tr("settings.title")),
                )
                .child(
                    div()
                        .id("accessibility-settings-help")
                        .text_size(px(shell.ui_font_size_small))
                        .text_color(shell.text_muted)
                        .child(pica_ui::i18n::tr("settings.theme_description"))
                        .test_support(),
                )
                .child(
                    div()
                        .id("accessibility-search-summary")
                        .text_size(px(shell.ui_font_size_small))
                        .text_color(shell.text_muted)
                        .child(search_summary)
                        .test_support(),
                )
                .child(
                    div()
                        .id("accessibility-placeholder")
                        .child(self.placeholder.clone())
                        .test_support(),
                )
                .child(
                    components::ListRow::new(
                        "accessibility-hover",
                        pica_ui::i18n::tr("search.results"),
                    )
                    .icon(components::Icon::Search)
                    .muted(true)
                    .detail("12")
                    .tooltip(ACCESSIBILITY_TOOLTIP),
                )
                .child(
                    components::ListRow::new(
                        "accessibility-selected",
                        pica_ui::i18n::tr("settings.theme"),
                    )
                    .icon(components::Icon::FileText)
                    .muted(true)
                    .active(true)
                    .detail("12"),
                )
                .child(
                    components::ListRow::new(
                        "accessibility-normal-row",
                        pica_ui::i18n::tr("activity.files"),
                    )
                    .icon(components::Icon::FileText),
                )
                .child(
                    components::ListRow::new(
                        "accessibility-focused-row",
                        pica_ui::i18n::tr("quick_open.title"),
                    )
                    .icon(components::Icon::Search)
                    .focus_indicator(true),
                )
                .child(
                    components::ListRow::new(
                        "accessibility-focused-selected-row",
                        pica_ui::i18n::tr("activity.outline"),
                    )
                    .icon(components::Icon::FileText)
                    .active(true)
                    .focus_indicator(true),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(shell.space_sm))
                        .child(
                            components::Button::new("accessibility-primary")
                                .label(pica_ui::i18n::tr("settings.save"))
                                .primary(),
                        )
                        .child(
                            components::Button::new("accessibility-disabled")
                                .label(pica_ui::i18n::tr("settings.save"))
                                .primary()
                                .disabled(true),
                        )
                        .child(
                            components::Button::new("accessibility-danger")
                                .label(pica_ui::i18n::tr("files.delete"))
                                .icon(components::Icon::Warning)
                                .kind(components::ButtonKind::Danger),
                        ),
                )
                .child(
                    div()
                        .id("accessibility-disabled-segment")
                        .child(
                            components::SegmentedControl::new("accessibility-disabled-options")
                                .option(pica_ui::i18n::tr("settings.light"))
                                .option(pica_ui::i18n::tr("settings.dark"))
                                .selected(0)
                                .disabled(true),
                        )
                        .test_support(),
                )
                .child(
                    components::Switch::new("accessibility-disabled-switch")
                        .label(pica_ui::i18n::tr("settings.theme"))
                        .disabled(true),
                )
        }
    }

    /// The production navigation hierarchy plus dense and inert control states.
    struct IconTargetsView;

    impl Render for IconTargetsView {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            let theme = Theme::current(cx);
            let shell = theme.shell;
            let activity = components::ActivityBar::new("icon-targets-activity")
                .item(components::Icon::Files, pica_ui::i18n::tr("panels.files"))
                .item(
                    components::Icon::Outline,
                    pica_ui::i18n::tr("panels.outline"),
                )
                .item(components::Icon::Search, pica_ui::i18n::tr("panels.search"))
                .item_with_badge(
                    components::Icon::Bot,
                    pica_ui::i18n::tr("panels.review"),
                    components::CountBadge::new(2),
                )
                .item(
                    components::Icon::Error,
                    pica_ui::i18n::tr("panels.problems"),
                )
                .footer_item(
                    components::Icon::TextSearch,
                    pica_ui::i18n::tr("menu.go_to_file"),
                )
                .footer_item(
                    components::Icon::Settings,
                    pica_ui::i18n::tr("shell.settings_tooltip"),
                )
                .active(Some(0));
            div()
                .size_full()
                .flex()
                .bg(theme.editor_background)
                .text_color(shell.text)
                .child(activity)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(shell.space_md))
                        .p(px(shell.space_lg))
                        .child(
                            components::SectionHeader::new(pica_ui::i18n::tr("panels.files"))
                                .count(components::CountBadge::new(2))
                                .action(
                                    components::icon_button(
                                        "icon-targets-refresh",
                                        components::Icon::Refresh,
                                        pica_ui::i18n::tr("files.refresh"),
                                    )
                                    .loading(true),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .gap(px(shell.gap))
                                .child(components::icon_button(
                                    "icon-targets-search",
                                    components::Icon::Search,
                                    pica_ui::i18n::tr("panels.search"),
                                ))
                                .child(components::icon_button(
                                    "icon-targets-quick-open",
                                    components::Icon::TextSearch,
                                    pica_ui::i18n::tr("menu.go_to_file"),
                                ))
                                .child(
                                    components::icon_button(
                                        "icon-targets-disabled",
                                        components::Icon::Close,
                                        pica_ui::i18n::tr("shell.close_tab"),
                                    )
                                    .disabled(true),
                                )
                                .child(
                                    components::icon_button(
                                        "icon-targets-inline",
                                        components::Icon::Plus,
                                        pica_ui::i18n::tr("files.new_file"),
                                    )
                                    .inline_icon(),
                                ),
                        )
                        .child(
                            div().flex().child(
                                components::Button::new("icon-targets-long-label")
                                    .icon(components::Icon::ExternalLink)
                                    .label(
                                        "非常长的中文文件名-long-search-result🙂.md — settings and export",
                                    )
                                    .ghost()
                                    .small()
                                    .flex_fill(),
                            ),
                        )
                        .child(
                            components::ListRow::new(
                                "icon-targets-file-row",
                                "非常长的中文文件名-long-search-result🙂.md",
                            )
                            .icon(components::Icon::FileText)
                            .detail("12")
                            .tooltip("目录🚀/非常长的中文路径/search-result🙂.md"),
                        )
                        .child(
                            components::ListRow::new(
                                "icon-targets-folder-row",
                                pica_ui::i18n::tr("panels.files"),
                            )
                            .icon(components::Icon::FolderOpen)
                            .active(true),
                        ),
                )
        }
    }

    include!("rendering/workbench_bench.rs");
    include!("rendering/acceptance_stats.rs");
    include!("rendering/acceptance_path.rs");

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
            "---\ntitle: Release Notes\ndraft: true\ntags: [release, editor]\ndate: 2026-11-29\nauthor: Pica Team\n---\n# Release Notes\n\nCross-platform chrome uses semantic tokens in both themes.🙂 \n\n```rust\nfn main() {}\n",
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
            SettingsManager::ensure(cx).update(cx, |manager, cx| {
                let mut settings = manager.settings().clone();
                settings.plugins.set_enabled("workspace_tools", true);
                settings.plugins.set_enabled("agent_review", true);
                settings.plugins.set_enabled("note_media", true);
                settings.plugins.set_enabled("markdown_checks", true);
                settings.plugins.set_enabled("document_export", true);
                manager.save(settings, cx).expect("enable document export");
            });
            pica_ui::keymap::install(cx);
            set_locale("en", cx);
        });
        if let Some(samples) = std::env::var_os("PICA_UI_ACCEPTANCE_PATH") {
            measure_path(&mut cx, Path::new(&samples));
            return;
        }
        if std::env::var_os("PICA_UI_ACCEPTANCE_BENCH").is_some() {
            measure_workbench(&mut cx);
            return;
        }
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
        let export_button = cx
            .update_window(window, |_, window, _| {
                let button = window.find(("export-document", 0usize));
                assert!(button.visible(), "the Markdown pane shows Export");
                assert_eq!(button.bounds().size, size(px(32.0), px(32.0)));
                button.bounds()
            })
            .expect("inspect the visible export button");
        assert_inside_window("export toolbar button", export_button, 1200.0, 800.0);
        cx.update_window(window, |_, window, _| {
            let back = window.find(("document-return", 0usize));
            assert!(back.visible());
            assert!(
                back.bounds().size.width > px(24.0),
                "wide pane has a labeled return action"
            );
        })
        .expect("inspect the document return action");
        let frontmatter_card = cx
            .update_window(window, |_, window, _| {
                let card = window.find("frontmatter-card");
                assert!(
                    card.visible(),
                    "valid frontmatter renders as a metadata card"
                );
                card.bounds()
            })
            .expect("inspect frontmatter card");
        assert_inside_window("frontmatter card", frontmatter_card, 1200.0, 800.0);
        let light = cx
            .capture_screenshot(window)
            .expect("real offscreen rendering must be available");
        assert_rendered("light", &light, 1200, 800);
        assert_region_has_minimum_detail("light Export glyph", &light, export_button, 1200.0, 2);
        assert_region_has_minimum_detail(
            "light frontmatter card",
            &light,
            frontmatter_card,
            1200.0,
            20,
        );

        cx.update(|cx| ThemeChoice::Dark.install(cx));
        render_frames(&mut cx, window);
        let dark = cx
            .capture_screenshot(window)
            .expect("real offscreen rendering must be available");
        assert_rendered("dark", &dark, 1200, 800);
        assert_region_has_minimum_detail("dark Export glyph", &dark, export_button, 1200.0, 2);
        assert_region_has_minimum_detail(
            "dark frontmatter card",
            &dark,
            frontmatter_card,
            1200.0,
            20,
        );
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
        for (locale, load_disk_name, recovery_name, settings_name, notices_name) in [
            (
                "en",
                "load-disk-confirmation-en.png",
                "recovery-center-en.png",
                "settings-conflict-en.png",
                "notice-center-en.png",
            ),
            (
                "zh-CN",
                "load-disk-confirmation-zh-cn.png",
                "recovery-center-zh-cn.png",
                "settings-conflict-zh-cn.png",
                "notice-center-zh-cn.png",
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
            capture_notices(
                &mut cx,
                locale,
                screenshot_directory.as_deref(),
                notices_name,
            );
            for (dark, theme_name) in [(false, "light"), (true, "dark")] {
                let language_name = if locale == "en" { "en" } else { "zh-cn" };
                let filename = format!("window-menu-{theme_name}-{language_name}.png");
                capture_window_menu(
                    &mut cx,
                    window,
                    locale,
                    dark,
                    screenshot_directory.as_deref(),
                    &filename,
                );
                let filename = format!("command-palette-{theme_name}-{language_name}.png");
                capture_command_palette(
                    &mut cx,
                    window,
                    &workbench,
                    locale,
                    dark,
                    screenshot_directory.as_deref(),
                    &filename,
                );
                let filename = format!("accessibility-{theme_name}-{language_name}.png");
                capture_accessibility(
                    &mut cx,
                    locale,
                    dark,
                    1.0,
                    screenshot_directory.as_deref(),
                    &filename,
                );
                if locale == "en" {
                    let filename = format!("accessibility-{theme_name}-{language_name}-2x.png");
                    capture_accessibility(
                        &mut cx,
                        locale,
                        dark,
                        2.0,
                        screenshot_directory.as_deref(),
                        &filename,
                    );
                }
                for scale in [1.0, 2.0] {
                    let scale_name = if scale == 1.0 { "1x" } else { "2x" };
                    let filename =
                        format!("icon-targets-{theme_name}-{language_name}-{scale_name}.png");
                    capture_icon_targets(
                        &mut cx,
                        locale,
                        dark,
                        scale,
                        screenshot_directory.as_deref(),
                        &filename,
                    );
                }
            }
        }
        capture_narrow_command_palette(&mut cx, &root, screenshot_directory.as_deref());
        capture_live_headings(&mut cx, screenshot_directory.as_deref());
        capture_workspace_pages(&mut cx, window, &workbench, screenshot_directory.as_deref());
        if let Some(directory) = screenshot_directory.as_deref() {
            capture_folders(&mut cx, window, &workbench, directory);
            capture_plugin_management(&mut cx, &root, directory);
        }

        println!(
            "rendering: light/dark workbench, Review/Workspace Problems, English/zh-CN window menus, recovery/notification/accessibility/icon-target safeguards rendered"
        );
    }

    fn capture_live_headings(cx: &mut HeadlessAppContext, screenshot_directory: Option<&Path>) {
        let workspace = tempfile::tempdir().expect("heading workspace");
        let root = workspace.path();
        let sample = "# 田野记录 Field notes\n## 春季访谈方法与观察 Working in the neighbourhood `field notes`\n记录走访时的背景与问题。\n\n## 访谈安排 Schedule\n- 周五下午走访\n\n## 记录表 Notes\n| 地点 | 事项 |\n| --- | --- |\n| 社区 | 走访 |\n\n## 采样 Sample\n```text\nfollow_up = true\n```\n";
        std::fs::write(root.join("headings.md"), sample).expect("heading note");
        let store = RecoveryStore::new(root.join("recovery"));
        let (window, workbench) = open_narrow_workbench(cx, root, store, Some("headings.md"));
        let offset = BufferOffset::new(sample.find("neighbourhood").expect("heading anchor"));
        for (theme, file) in [
            (ThemeChoice::Light, "live-headings-light.png"),
            (ThemeChoice::Dark, "live-headings-dark.png"),
        ] {
            cx.update(|cx| theme.install(cx));
            render_frames(cx, window);
            cx.update_window(window, |_, _, cx| {
                let editor = workbench.read(cx).active_editor().expect("editor").read(cx);
                let caret = editor.caret_bounds(offset).expect("visible heading caret");
                assert_inside_window("heading caret", caret, NARROW_WIDTH, NARROW_HEIGHT);
            })
            .expect("heading geometry");
            let image = cx
                .capture_screenshot(window)
                .expect("capture Live headings");
            assert_rendered(file, &image, NARROW_WIDTH as u32, NARROW_HEIGHT as u32);
            save(screenshot_directory, file, &image);
        }
        for _ in 0..2 {
            cx.update_window(window, |_, _, cx| {
                workbench.update(cx, |view, cx| view.toggle_projection(cx));
            })
            .expect("toggle projection");
            render_frames(cx, window);
            cx.update_window(window, |_, _, cx| {
                let view = workbench.read(cx);
                let editor = view.active_editor().expect("editor").read(cx);
                assert!(editor.caret_bounds(offset).is_some(), "same heading text");
                let model = view.model().expect("workspace").read(cx);
                let document = model
                    .document(view.active_document().expect("active"))
                    .expect("document");
                assert!(!document.is_dirty(), "projection changes no text");
            })
            .expect("verify projection");
        }
    }

    fn capture_plugin_management(cx: &mut HeadlessAppContext, root: &Path, directory: &Path) {
        for (locale, theme, file) in [
            ("en", ThemeChoice::Light, "plugins-narrow-light-en.png"),
            ("zh-CN", ThemeChoice::Dark, "plugins-narrow-dark-zh-CN.png"),
        ] {
            cx.update(|cx| {
                set_locale(locale, cx);
                theme.install(cx);
            });
            let store = RecoveryStore::new(root.join(".pica-rendering-recovery"));
            let (window, workbench) = open_narrow_workbench(cx, root, store, None);
            cx.update_window(window, |_, window, cx| {
                workbench.update(cx, |view, cx| {
                    view.open_settings(window, cx);
                    view.settings().update(cx, |panel, cx| {
                        panel.select_section(SettingsSection::Plugins, cx);
                    });
                });
            })
            .expect("open plugin management");
            render_frames(cx, window);
            let filter = cx
                .update_window(window, |_, window, _| {
                    let filter = window.find("plugins-enabled-only");
                    assert!(filter.visible(), "{locale}: visible enabled-only filter");
                    filter.bounds()
                })
                .expect("inspect plugin filter");
            assert_inside("plugin filter", filter);
            let image = cx.capture_screenshot(window).expect("capture plugins");
            assert_rendered(file, &image, NARROW_WIDTH as u32, NARROW_HEIGHT as u32);
            save(Some(directory), file, &image);
        }
    }

    fn capture_folders(
        cx: &mut HeadlessAppContext,
        window: AnyWindowHandle,
        workbench: &Entity<WorkbenchView>,
        directory: &Path,
    ) {
        let workspace = tempfile::tempdir().expect("folder gallery fixture");
        let root = workspace.path().join("工作笔记");
        for (folder, heading, excerpt) in [
            ("研究", "阅读笔记", "记录读过的论文、问题和引用来源。"),
            ("项目", "工作计划", "梳理正在进行的项目和接下来的安排。"),
            ("资料", "常用资料", "整理文档、参考书目和技术笔记。"),
            ("写作", "草稿", "整理文章结构和还需要核对的段落。"),
        ] {
            std::fs::create_dir_all(root.join(folder)).expect("folder fixture");
            std::fs::write(
                root.join(folder).join("索引.md"),
                format!("# {heading}\n\n{excerpt}\n"),
            )
            .expect("folder note");
        }
        std::fs::write(
            root.join("README.md"),
            "# 工作区索引\n\n用来写作、读书和整理项目资料。",
        )
        .expect("gallery file");
        std::fs::write(root.join(".gitignore"), "draft.md\n").expect("gallery rules");
        cx.update_window(window, |_, window, cx| {
            workbench.update(cx, |view, cx| {
                view.open_folder(&root, window, cx)
                    .expect("gallery workspace");
                view.browse_folder(None, window, cx);
            });
            set_locale("zh-CN", cx);
        })
        .expect("open folder browser");
        cx.run_until_parked();

        for (theme, file) in [
            (ThemeChoice::Light, "folders-light.png"),
            (ThemeChoice::Dark, "folders-dark.png"),
        ] {
            cx.update(|cx| theme.install(cx));
            render_frames(cx, window);
            cx.run_until_parked();
            render_frames(cx, window);
            let image = cx
                .capture_screenshot(window)
                .expect("capture folder browser");
            save(Some(directory), file, &image);
        }
    }

    fn capture_workspace_pages(
        cx: &mut HeadlessAppContext,
        window: AnyWindowHandle,
        workbench: &Entity<WorkbenchView>,
        screenshot_directory: Option<&Path>,
    ) {
        cx.update(|cx| {
            ThemeChoice::Light.install(cx);
            set_locale("en", cx);
        });

        // Build one real pending proposal through the same Live MCP boundary as
        // an Agent. No proposal text or private workspace is involved.
        cx.update_window(window, |_, _, cx| {
            let model = workbench
                .read(cx)
                .model()
                .cloned()
                .expect("workspace model");
            model.update(cx, |model, cx| {
                model.set_mcp_mode(pica_mcp::WriteMode::ReviewRequired);
                let initialize = serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "initialize",
                    "params": {
                        "protocolVersion": "2025-06-18",
                        "clientInfo": {"name": "offscreen-review"}
                    }
                })
                .to_string();
                let response = model
                    .handle_live_message(&initialize, cx)
                    .expect("initialize response");
                assert!(response.contains("\"result\""), "{response}");
                let read = serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": "tools/call",
                    "params": {"name": "doc_read", "arguments": {"path": "release.md"}}
                })
                .to_string();
                let response = model.handle_live_message(&read, cx).expect("read response");
                let response: serde_json::Value =
                    serde_json::from_str(&response).expect("read JSON");
                let revision = response["result"]["structuredContent"]["revision"]
                    .as_u64()
                    .expect("document revision");
                let apply = serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": 3,
                    "method": "tools/call",
                    "params": {
                        "name": "doc_apply_edits",
                        "arguments": {
                            "path": "release.md",
                            "expected_revision": revision,
                            "edits": [{
                                "range": {"start": 0, "end": 0},
                                "replacement": "Agent proposal 🙂\n\n"
                            }]
                        }
                    }
                })
                .to_string();
                let response = model
                    .handle_live_message(&apply, cx)
                    .expect("apply response");
                assert!(response.contains("pending_review"), "{response}");
            });
        })
        .expect("create synthetic review proposal");

        render_frames(cx, window);
        cx.update_window(window, |_, window, cx| {
            let review = window.find("status-review");
            assert!(
                review
                    .label()
                    .is_some_and(|label| label.contains("1 pending review"))
            );
            window.click("status-review", cx);
        })
        .expect("open Review page from status bar");
        cx.run_until_parked();
        render_frames(cx, window);
        let diff = cx
            .update_window(window, |_, window, _| {
                let diff = window.find("agent-diff");
                assert!(diff.visible(), "Review diff is visible");
                assert!(diff.bounds().size.width > px(400.0), "{:?}", diff.bounds());
                assert!(diff.bounds().size.height > px(200.0), "{:?}", diff.bounds());
                let accept = window.find("agent-accept");
                assert!(accept.visible(), "fixed Accept control is visible");
                assert_inside_window("Review Accept", accept.bounds(), 1200.0, 800.0);
                diff.bounds()
            })
            .expect("inspect Review page");
        assert_inside_window("Review diff", diff, 1200.0, 800.0);
        let review = cx.capture_screenshot(window).expect("capture Review page");
        assert_rendered("Review", &review, 1200, 800);
        assert_region_has_minimum_detail("Review diff", &review, diff, 1200.0, 20);
        save(screenshot_directory, "review-center.png", &review);

        cx.update_window(window, |_, window, cx| {
            window.click("status-problems", cx);
        })
        .expect("open Workspace Problems page from status bar");
        cx.run_until_parked();
        render_frames(cx, window);
        let list = cx
            .update_window(window, |_, window, _| {
                let list = window.find("workspace-problems-list");
                assert!(list.visible(), "workspace diagnostic list is visible");
                assert!(list.bounds().size.width > px(500.0), "{:?}", list.bounds());
                assert!(list.bounds().size.height > px(200.0), "{:?}", list.bounds());
                let fix = window.find("workspace-fix-all");
                assert!(fix.visible(), "global safe-fix control is visible");
                assert_ne!(
                    fix.disabled(),
                    Some(true),
                    "synthetic diagnostics have safe fixes"
                );
                assert_inside_window("workspace fix all", fix.bounds(), 1200.0, 800.0);
                list.bounds()
            })
            .expect("inspect Workspace Problems page");
        assert_inside_window("Workspace Problems list", list, 1200.0, 800.0);
        let problems = cx
            .capture_screenshot(window)
            .expect("capture Workspace Problems page");
        assert_rendered("Workspace Problems", &problems, 1200, 800);
        assert_region_has_minimum_detail("Workspace Problems list", &problems, list, 1200.0, 20);
        save(screenshot_directory, "workspace-problems.png", &problems);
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

    #[cfg(not(target_os = "macos"))]
    fn capture_window_menu(
        cx: &mut HeadlessAppContext,
        window: AnyWindowHandle,
        locale: &'static str,
        dark: bool,
        screenshot_directory: Option<&Path>,
        filename: &str,
    ) {
        cx.update(|cx| {
            set_locale(locale, cx);
            if dark {
                ThemeChoice::Dark.install(cx);
            } else {
                ThemeChoice::Light.install(cx);
            }
        });
        render_frames(cx, window);
        cx.update_window(window, |_, window, cx| {
            // AppMenu's facade children retain the registered menu order.
            // New Window adds one stop before Open Recent.
            window.click(("app-menu", 1usize), cx);
            for _ in 0..6 {
                window.press("down", cx);
            }
            window.press("right", cx);
        })
        .expect("open File and Open Recent with the keyboard");
        render_frames(cx, window);
        let (clear, muted) = cx
            .update_window(window, |_, window, cx| {
                let clear = pica_ui::i18n::tr("menu.clear_recents");
                let bounds = window.find_by_label(&clear).bounds();
                let muted = gpui::Rgba::from(Theme::current(cx).text_muted);
                (bounds, muted)
            })
            .expect("locate the disabled Clear Menu row");
        let image = cx.capture_screenshot(window).expect("capture window menu");
        assert_rendered(filename, &image, 1200, 800);
        assert_region_has_minimum_detail(filename, &image, clear, 1200.0, 3);
        let expected = [
            (muted.r * 255.0).round() as u8,
            (muted.g * 255.0).round() as u8,
            (muted.b * 255.0).round() as u8,
        ];
        assert_region_has_colour(filename, &image, clear, 1200.0, expected);
        save(screenshot_directory, filename, &image);
        cx.update_window(window, |_, window, cx| {
            window.press("escape", cx);
            window.press("escape", cx);
        })
        .expect("close the window menu");
        render_frames(cx, window);
    }

    #[cfg(target_os = "macos")]
    fn capture_window_menu(
        _: &mut HeadlessAppContext,
        _: AnyWindowHandle,
        _: &'static str,
        _: bool,
        _: Option<&Path>,
        _: &str,
    ) {
        // macOS uses the native application menu rather than an in-window bar.
    }

    fn capture_command_palette(
        cx: &mut HeadlessAppContext,
        window: AnyWindowHandle,
        workbench: &Entity<WorkbenchView>,
        locale: &'static str,
        dark: bool,
        screenshot_directory: Option<&Path>,
        filename: &str,
    ) {
        cx.update(|cx| {
            set_locale(locale, cx);
            if dark {
                ThemeChoice::Dark.install(cx);
            } else {
                ThemeChoice::Light.install(cx);
            }
        });
        cx.update_window(window, |_, window, cx| {
            workbench.update(cx, |view, cx| {
                view.open_settings(window, cx);
                view.show_command_palette(window, cx);
            });
        })
        .expect("open command palette over settings");
        render_frames(cx, window);
        let (rows, reason, shortcut, muted) = cx
            .update_window(window, |_, window, cx| {
                window.find_by_label(&pica_ui::i18n::tr("command_palette.title"));
                let media_row = workbench
                    .read(cx)
                    .command_palette()
                    .expect("open command palette")
                    .read(cx)
                    .listed()
                    .iter()
                    .position(|id| *id == pica_ui::action_registry::INSERT_MEDIA_ID)
                    .expect("insert media command");
                let rows = window.find("command-palette-rows").bounds();
                let reason = window.find(("command-palette-reason", media_row)).bounds();
                let shortcut = window
                    .find(("command-palette-shortcut", media_row))
                    .bounds();
                let muted = gpui::Rgba::from(Theme::current(cx).shell.text_muted);
                (rows, reason, shortcut, muted)
            })
            .expect("inspect command palette geometry");
        for (name, bounds) in [("rows", rows), ("reason", reason), ("shortcut", shortcut)] {
            assert_inside_window(name, bounds, 1200.0, 800.0);
        }
        let image = cx
            .capture_screenshot(window)
            .expect("capture command palette");
        assert_rendered(filename, &image, 1200, 800);
        assert_region_has_minimum_detail(filename, &image, rows, 1200.0, 3);
        assert_region_has_minimum_detail(filename, &image, shortcut, 1200.0, 2);
        let expected = [
            (muted.r * 255.0).round() as u8,
            (muted.g * 255.0).round() as u8,
            (muted.b * 255.0).round() as u8,
        ];
        assert_region_has_colour(filename, &image, reason, 1200.0, expected);
        save(screenshot_directory, filename, &image);
        cx.update_window(window, |_, window, cx| {
            window.press("escape", cx);
            workbench.update(cx, |view, cx| view.close_settings(window, cx));
        })
        .expect("close palette and settings");
        render_frames(cx, window);
    }

    fn capture_narrow_command_palette(
        cx: &mut HeadlessAppContext,
        root: &Path,
        screenshot_directory: Option<&Path>,
    ) {
        cx.update(|cx| {
            set_locale("en", cx);
            ThemeChoice::Light.install(cx);
        });
        let store = RecoveryStore::new(root.join(".pica-rendering-recovery"));
        let (narrow, narrow_view) = open_narrow_workbench(cx, root, store, None);
        cx.update_window(narrow, |_, window, cx| {
            narrow_view.update(cx, |view, cx| {
                view.open_settings(window, cx);
                view.show_command_palette(window, cx);
            });
        })
        .expect("open narrow command palette");
        render_frames(cx, narrow);
        let rows = cx
            .update_window(narrow, |_, window, _| {
                window.find("command-palette-rows").bounds()
            })
            .expect("narrow command palette rows");
        assert_inside_window("narrow command palette", rows, NARROW_WIDTH, NARROW_HEIGHT);
        let image = cx
            .capture_screenshot(narrow)
            .expect("capture narrow palette");
        assert_rendered("command-palette-narrow-light-en.png", &image, 520, 700);
        assert_region_has_minimum_detail("narrow command palette", &image, rows, NARROW_WIDTH, 3);
        save(
            screenshot_directory,
            "command-palette-narrow-light-en.png",
            &image,
        );
        cx.update_window(narrow, |_, window, cx| {
            window.press("escape", cx);
            narrow_view.update(cx, |view, cx| view.close_settings(window, cx));
        })
        .expect("close narrow palette");
        render_frames(cx, narrow);
    }

    fn capture_icon_targets(
        cx: &mut HeadlessAppContext,
        locale: &'static str,
        dark: bool,
        scale: f32,
        screenshot_directory: Option<&Path>,
        filename: &str,
    ) {
        const WIDTH: f32 = 520.0;
        const HEIGHT: f32 = 520.0;
        cx.update(|cx| {
            set_locale(locale, cx);
            if dark {
                ThemeChoice::Dark.install(cx);
            } else {
                ThemeChoice::Light.install(cx);
            }
        });
        let (window, _) = cx
            .update(|cx| {
                components::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds {
                            origin: Default::default(),
                            size: size(px(WIDTH), px(HEIGHT)),
                        })),
                        focus: false,
                        show: false,
                        ..WindowOptions::default()
                    },
                    cx,
                    |_, cx| cx.new(|_| IconTargetsView),
                )
            })
            .expect("headless icon target window");
        cx.simulate_window_scale_factor_change(window, scale);
        render_frames(cx, window);
        cx.update_window(window, |_, window, cx| {
            let mut focused = false;
            // Non-macOS windows include their application menus in the same
            // keyboard order before the content controls.
            for _ in 0..24 {
                window.press("tab", cx);
                focused = window.find("icon-targets-search").focused() == Some(true);
                if focused {
                    break;
                }
            }
            let focused_path = window
                .elements()
                .into_iter()
                .find(|element| element.focused() == Some(true))
                .map(|element| element.path().to_vec());
            assert!(
                focused,
                "{locale} {dark}: keyboard focuses the search action; current focus {focused_path:?}"
            );
            window.hover("icon-targets-quick-open", cx);
        })
        .expect("focus and hover icon actions");
        cx.advance_clock(std::time::Duration::from_millis(800));
        cx.run_until_parked();
        render_frames(cx, window);
        let regions = cx
            .update_window(window, |_, window, cx| {
                let shell = Theme::current(cx).shell;
                let mut regions = Vec::new();
                for (selector, target) in [
                    ("icon-targets-refresh", shell.toolbar_hit_target),
                    ("icon-targets-search", shell.toolbar_hit_target),
                    ("icon-targets-quick-open", shell.toolbar_hit_target),
                    ("icon-targets-disabled", shell.toolbar_hit_target),
                    ("icon-targets-inline", shell.inline_hit_target),
                ] {
                    let element = window.find(selector);
                    assert!(element.visible(), "{locale} {dark}: {selector} is visible");
                    assert_eq!(element.bounds().size, size(px(target), px(target)));
                    assert_inside_window(selector, element.bounds(), WIDTH, HEIGHT);
                    regions.push((selector, element.bounds()));
                }
                for index in [0, 5, 6] {
                    let element = window.find(components::ActivityBar::item_id(index));
                    assert_eq!(
                        element.bounds().size,
                        size(px(shell.activity_hit_target), px(shell.activity_hit_target))
                    );
                    assert_inside_window("activity target", element.bounds(), WIDTH, HEIGHT);
                    regions.push(("activity target", element.bounds()));
                }
                let file_row = window.find("icon-targets-file-row");
                assert_eq!(file_row.bounds().size.height, px(shell.row_height));
                assert_inside_window("file row", file_row.bounds(), WIDTH, HEIGHT);
                regions.push(("file row", file_row.bounds()));
                let long_label = window.find("icon-targets-long-label");
                assert_inside_window("long label", long_label.bounds(), WIDTH, HEIGHT);
                regions.push(("long label", long_label.bounds()));
                let search = window.find("icon-targets-search").bounds();
                let quick = window.find("icon-targets-quick-open").bounds();
                assert!(search.origin.x + search.size.width <= quick.origin.x);

                let tooltip_background: gpui::Background =
                    gpui_kit::component::Theme::global(cx).popover.into();
                // The tooltip is centred above its target, and its width follows the
                // localised label (the zh-CN label paints narrower than the English one),
                // so identify it by popover background and placement rather than width.
                let target_left = quick.origin.x.as_f32();
                let target_width = quick.size.width.as_f32();
                let target_top = quick.origin.y.as_f32();
                let target_centre = target_left + target_width / 2.0;
                let tooltip_bounds = window
                    .painted_quads()
                    .iter()
                    .filter(|quad| quad.background == tooltip_background)
                    .map(|quad| Bounds {
                        origin: point(
                            px(quad.bounds.origin.x.as_f32() / scale),
                            px(quad.bounds.origin.y.as_f32() / scale),
                        ),
                        size: size(
                            px(quad.bounds.size.width.as_f32() / scale),
                            px(quad.bounds.size.height.as_f32() / scale),
                        ),
                    })
                    .find(|bounds| {
                        let left = bounds.origin.x.as_f32();
                        let width = bounds.size.width.as_f32();
                        let bottom = bounds.origin.y.as_f32() + bounds.size.height.as_f32();
                        width > target_width
                            && bottom <= target_top
                            && ((left + width / 2.0) - target_centre).abs() <= 2.0
                    })
                    .expect("the hovered Quick Open tooltip above its target");
                assert_inside_window("tooltip", tooltip_bounds, WIDTH, HEIGHT);
                regions.push(("tooltip", tooltip_bounds));
                regions
            })
            .expect("inspect icon target states");
        let image = cx.capture_screenshot(window).expect("capture icon targets");
        assert_rendered(filename, &image, WIDTH as u32, HEIGHT as u32);
        for (label, bounds) in regions {
            let minimum_colours = if label == "icon-targets-disabled" {
                // A one-stroke Close glyph needs only proof of non-empty
                // antialiased pixels, not the colour diversity of wrapped text.
                2
            } else {
                5
            };
            assert_region_has_minimum_detail(label, &image, bounds, WIDTH, minimum_colours);
        }
        save(screenshot_directory, filename, &image);
    }

    fn capture_accessibility(
        cx: &mut HeadlessAppContext,
        locale: &'static str,
        dark: bool,
        scale: f32,
        screenshot_directory: Option<&Path>,
        filename: &str,
    ) {
        const WIDTH: f32 = 900.0;
        const HEIGHT: f32 = 700.0;
        cx.update(|cx| {
            set_locale(locale, cx);
            if dark {
                ThemeChoice::Dark.install(cx);
            } else {
                ThemeChoice::Light.install(cx);
            }
        });
        let (window, _) = cx
            .update(|cx| {
                components::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds {
                            origin: Default::default(),
                            size: size(px(WIDTH), px(HEIGHT)),
                        })),
                        focus: false,
                        show: false,
                        ..WindowOptions::default()
                    },
                    cx,
                    |window, cx| cx.new(|cx| AccessibilityView::new(window, cx)),
                )
            })
            .expect("headless accessibility window");
        cx.simulate_window_scale_factor_change(window, scale);
        render_frames(cx, window);
        cx.update_window(window, |_, window, cx| {
            window.hover("accessibility-hover", cx);
            render_frame(window, cx);
        })
        .expect("hover the secondary search row");
        cx.advance_clock(std::time::Duration::from_millis(800));
        cx.run_until_parked();
        render_frames(cx, window);
        let regions = cx
            .update_window(window, |_, window, cx| {
                let mut regions = Vec::new();
                for selector in [
                    "accessibility-settings-help",
                    "accessibility-search-summary",
                    "accessibility-placeholder",
                    "accessibility-hover",
                    "accessibility-selected",
                    "accessibility-normal-row",
                    "accessibility-focused-row",
                    "accessibility-focused-selected-row",
                    "accessibility-primary",
                    "accessibility-disabled",
                    "accessibility-danger",
                    "accessibility-disabled-segment",
                    "accessibility-disabled-switch",
                ] {
                    let element = window.find(selector);
                    assert!(element.visible(), "{locale} {dark}: {selector} is visible");
                    assert_inside_window(selector, element.bounds(), WIDTH, HEIGHT);
                    regions.push((selector, element.bounds()));
                }
                let tooltip_background: gpui::Background =
                    gpui_kit::component::Theme::global(cx).popover.into();
                let scale_factor = window.scale_factor();
                let tooltip_bounds = window
                    .painted_quads()
                    .iter()
                    .find(|quad| {
                        quad.background == tooltip_background
                            && quad.bounds.size.width.as_f32() / scale_factor > 200.0
                    })
                    .map(|quad| Bounds {
                        origin: point(
                            px(quad.bounds.origin.x.as_f32() / scale_factor),
                            px(quad.bounds.origin.y.as_f32() / scale_factor),
                        ),
                        size: size(
                            px(quad.bounds.size.width.as_f32() / scale_factor),
                            px(quad.bounds.size.height.as_f32() / scale_factor),
                        ),
                    })
                    .expect("the hovered row's painted tooltip");
                assert_inside_window("tooltip", tooltip_bounds, WIDTH, HEIGHT);
                regions.push(("tooltip", tooltip_bounds));
                regions
            })
            .expect("inspect accessibility states");
        let image = cx
            .capture_screenshot(window)
            .expect("capture accessibility states");
        assert_rendered(
            locale,
            &image,
            (WIDTH * scale) as u32,
            (HEIGHT * scale) as u32,
        );
        let gray = image::imageops::grayscale(&image);
        let sample = |selector: &str, at_edge: bool| {
            let (_, bounds) = regions
                .iter()
                .find(|(id, _)| *id == selector)
                .expect("row bounds");
            let x = if at_edge {
                bounds.origin.x.as_f32() + 1.0
            } else {
                bounds.right().as_f32() - 34.0
            };
            let y = bounds.center().y.as_f32();
            gray.get_pixel((x * scale) as u32, (y * scale) as u32).0[0]
        };
        let normal = sample("accessibility-normal-row", false);
        let hover = sample("accessibility-hover", false);
        let selected = sample("accessibility-selected", false);
        assert!(normal.abs_diff(selected) > normal.abs_diff(hover));
        assert_eq!(sample("accessibility-focused-row", false), normal);
        assert_eq!(
            sample("accessibility-focused-selected-row", false),
            selected
        );
        assert!(sample("accessibility-focused-row", true).abs_diff(normal) > 30);
        assert!(sample("accessibility-focused-selected-row", true).abs_diff(selected) > 30);
        for (label, bounds) in regions {
            assert_region_has_detail_in_window(label, &image, bounds, WIDTH);
        }
        if let Some(directory) = screenshot_directory {
            let monochrome = filename.replace(".png", "-grayscale.png");
            gray.save(directory.join(monochrome))
                .expect("save grayscale control states");
        }
        save(screenshot_directory, filename, &image);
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
        })
        .expect("open version comparison");
        cx.run_until_parked();
        cx.advance_clock(std::time::Duration::from_millis(600));
        render_frames(cx, window);
        if screenshot_directory.is_some() {
            let image = cx
                .capture_screenshot(window)
                .expect("capture version comparison");
            let button = cx
                .update_window(window, |_, w, _| w.find("compare-save-as").bounds())
                .expect("copy button");
            assert_region_has_detail("version comparison", &image, button);
            save(
                screenshot_directory,
                &format!("version-comparison-{locale}.png"),
                &image,
            );
        }
        cx.update_window(window, |_, window, cx| {
            render_frame(window, cx);
            window.click("compare-use", cx);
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
                let tenth = window.find(("compare-recovery", RECOVERY_DRAFTS - 1));
                assert_eq!(
                    tenth.label(),
                    Some(if locale == "en" {
                        "Compare versions"
                    } else {
                        "比较两个版本"
                    })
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
                let tenth = window.find(("compare-recovery", RECOVERY_DRAFTS - 1));
                assert!(tenth.visible(), "{locale}: the tenth draft is reachable");
                assert_inside(locale, tenth.bounds());
                assert!(
                    tenth.bounds().origin.y < before.origin.y,
                    "{locale}: the recovery viewport actually scrolled"
                );
                assert!(
                    !window.find(("compare-recovery", 0usize)).visible(),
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

    fn capture_notices(
        cx: &mut HeadlessAppContext,
        locale: &'static str,
        screenshot_directory: Option<&Path>,
        filename: &str,
    ) {
        let fixture = tempfile::tempdir().expect("notice fixture");
        let workspace = fixture.path().join("workspace");
        let name = "通知中心🚀/非常长的中文目录/未保存笔记-磁盘已满-中文🙂.md";
        let file = workspace.join(name);
        std::fs::create_dir_all(file.parent().expect("notice parent")).expect("workspace");
        std::fs::write(&file, "# 通知🙂\r\n\r\n```rust\r\nfn main() {}\r\n")
            .expect("document with a persistent diagnostic");
        let store = RecoveryStore::new(fixture.path().join("recovery"));
        let (window, view) = open_narrow_workbench(cx, &workspace, store, Some(name));
        cx.run_until_parked();
        let document = view.update(cx, |view, _| view.active_document().expect("document"));
        view.update(cx, |view, cx| {
            view.active_editor()
                .expect("active editable fixture")
                .update(cx, |e, cx| {
                    e.set_projection(pica_editor::ProjectionPolicy::RawSource, cx)
                })
        });
        let status = view.update(cx, |view, _| view.status().cloned().expect("status"));
        let detail = match locale {
            "en" => "simulated disk full: no space left on device; complete English detail 🙂",
            "zh-CN" => {
                "模拟磁盘已满：设备没有剩余空间；完整中文错误详情🙂🚀；请释放磁盘空间后重试，当前文档仍保留所有未保存编辑，完整详情不得被截断"
            }
            _ => unreachable!("the harness has two locales"),
        };
        let summary = pica_ui::i18n::text(
            "disk.not_saved",
            &[("error".to_owned(), detail.to_owned())],
            &format!("Not saved: {detail}. Your edits are kept."),
        )
        .to_string();
        let recovery_generation = status.update(cx, |status, cx| {
            let recovery_generation = status.show_global_notice(
                NoticeKind::Recovery,
                NoticeSeverity::Warning,
                pica_ui::i18n::text(
                    "recovery.unreadable",
                    &[("count".to_owned(), "1".to_owned())],
                    "1 crash draft(s) were retained but could not be read.",
                ),
                cx,
            );
            let conflict = pica_ui::i18n::text(
                "disk.conflict",
                &[("name".to_owned(), name.to_owned())],
                &format!("{name} changed on disk while you have unsaved edits."),
            )
            .to_string();
            status.show_document_notice(
                NoticeDraft::document(
                    document,
                    NoticeKind::Conflict,
                    NoticeSeverity::Warning,
                    name.to_owned(),
                    conflict.clone(),
                    conflict,
                ),
                cx,
            );
            recovery_generation
        });
        let generation = status.update(cx, |status, cx| {
            status.show_document_notice(
                NoticeDraft::document(
                    document,
                    NoticeKind::Save,
                    NoticeSeverity::Error,
                    name.to_owned(),
                    summary,
                    detail.to_owned(),
                ),
                cx,
            )
        });
        render_frames(cx, window);

        let (center_bounds, summary_bounds, position_bounds) = cx
            .update_window(window, |_, window, cx| {
                render_frame(window, cx);
                let before = (
                    window.find("status-problems").bounds(),
                    window.find("status-position").bounds(),
                );
                window.click("notice", cx);
                render_frame(window, cx);
                assert!(
                    status.read(cx).notice_center_open(),
                    "{locale}: center opens"
                );
                assert_eq!(status.read(cx).notices().len(), 3);
                let center = window.find("notice-center");
                let summary_button = window.find("notice");
                let errors = window.find("status-problems");
                let position = window.find("status-position");
                let full_summary = window.find(format!("notice-summary-{generation}"));
                let full_path = window.find(format!("notice-path-{generation}"));
                let full_detail = window.find(format!("notice-detail-{generation}"));
                let recovery_dismiss = window.find(format!("notice-dismiss-{recovery_generation}"));
                for (label, element) in [
                    ("center", &center),
                    ("summary", &summary_button),
                    ("errors", &errors),
                    ("position", &position),
                    ("full summary", &full_summary),
                    ("full path", &full_path),
                    ("full detail", &full_detail),
                    ("recovery dismissal", &recovery_dismiss),
                ] {
                    assert!(element.visible(), "{locale}: {label} is visible");
                    assert_inside(label, element.bounds());
                }
                let after = (errors.bounds(), position.bounds());
                assert_eq!(
                    before, after,
                    "{locale}: center expansion preserves the status bar"
                );
                assert!(
                    summary_button.bounds().origin.x + summary_button.bounds().size.width
                        <= errors.bounds().origin.x,
                    "{locale}: the long summary cannot overlap diagnostics"
                );
                assert_eq!(full_path.label(), Some(name), "{locale}: complete CJK path");
                assert_eq!(
                    full_detail.label(),
                    Some(detail),
                    "{locale}: complete error detail"
                );
                assert!(
                    full_summary.bounds().size.height > px(20.0),
                    "{locale}: the complete long summary wraps instead of clipping"
                );
                assert_eq!(
                    window.find(format!("notice-copy-{generation}")).label(),
                    Some(match locale {
                        "en" => "Copy details",
                        "zh-CN" => "复制详情",
                        _ => unreachable!(),
                    })
                );
                (center.bounds(), summary_button.bounds(), position.bounds())
            })
            .expect("inspect localized notification center");
        render_frames(cx, window);
        let image = cx
            .capture_screenshot(window)
            .expect("capture localized notification center");
        assert_rendered(locale, &image, NARROW_WIDTH as u32, NARROW_HEIGHT as u32);
        assert_region_has_detail("notification center", &image, center_bounds);
        assert_region_has_detail("truncated notification summary", &image, summary_bounds);
        assert_region_has_detail(
            "caret position beside a long notice",
            &image,
            position_bounds,
        );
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
        assert_region_has_minimum_detail(label, image, bounds, logical_width, 5);
    }

    fn assert_region_has_minimum_detail(
        label: &str,
        image: &RgbaImage,
        bounds: Bounds<Pixels>,
        logical_width: f32,
        minimum_colours: usize,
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
            colours.len() >= minimum_colours,
            "{label}: expected at least {minimum_colours} text/control colours, found {}",
            colours.len()
        );
    }

    fn assert_region_has_colour(
        label: &str,
        image: &RgbaImage,
        bounds: Bounds<Pixels>,
        logical_width: f32,
        expected: [u8; 3],
    ) {
        let (xs, ys) = device_region_in_window(image, bounds, logical_width);
        let found = ys
            .flat_map(|y| xs.clone().map(move |x| (x, y)))
            .any(|(x, y)| {
                let pixel = image.get_pixel(x, y);
                (0..3).all(|channel| pixel[channel].abs_diff(expected[channel]) <= 12)
            });
        assert!(
            found,
            "{label}: no pixels near expected disabled text colour {expected:?} in {bounds:?}"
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
