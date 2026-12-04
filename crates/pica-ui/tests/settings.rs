//! Settings page and application-wide persistence/synchronization tests.

#![allow(
    clippy::expect_used,
    reason = "integration test crates do not inherit the lib test allowances"
)]

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    AppContext as _, Entity, Focusable as _, Modifiers, ScrollDelta, TestAppContext,
    VisualTestContext, point, px, size,
};
use gpui_kit::component::Theme as ComponentTheme;
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use pica_settings::{AutoSaveMode, Settings, SettingsNoticeKind, SettingsStore, ThemeSetting};
use pica_ui::keymap::{OpenSettings, ToggleTheme, ZoomIn};
use pica_ui::{SettingsManager, Theme, ThemeChoice, WorkbenchView};

/// Settings apply the UI locale process-wide, and one test loads a Chinese
/// configuration, so each test thread holds this lock until it exits.
static LOCALE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

thread_local! {
    static LOCALE_GUARD: RefCell<Option<std::sync::MutexGuard<'static, ()>>> =
        const { RefCell::new(None) };
}

fn hold_locale() {
    LOCALE_GUARD.with(|guard| {
        let mut guard = guard.borrow_mut();
        if guard.is_none() {
            *guard = Some(
                LOCALE_LOCK
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            );
        }
    });
}

fn app(
    cx: &mut TestAppContext,
    store: SettingsStore,
) -> (Entity<WorkbenchView>, &mut VisualTestContext) {
    hold_locale();
    cx.update(|cx| {
        pica_ui::components::init(cx);
        pica_ui::keymap::install(cx);
        // Labels below are English: "follow the system" (the default, and
        // what Reset restores) must not depend on this machine's language.
        pica_ui::i18n::assume_system_languages(&["en"], cx);
        hold_locale();
        SettingsManager::install(store, cx);
    });
    let slot: Rc<RefCell<Option<Entity<WorkbenchView>>>> = Rc::default();
    let out = Rc::clone(&slot);
    let (_, visual) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|cx| WorkbenchView::new(window, cx));
        *out.borrow_mut() = Some(view.clone());
        pica_ui::components::window_root(view, window, cx)
    });
    let view = slot.borrow_mut().take().expect("workbench built");
    visual.simulate_resize(gpui::size(gpui::px(900.0), gpui::px(650.0)));
    (view, visual)
}

fn open(
    view: &Entity<WorkbenchView>,
    cx: &mut VisualTestContext,
) -> Entity<pica_ui::SettingsPanel> {
    view.update_in(cx, |view, window, cx| view.open_settings(window, cx));
    assert!(view.read_with(cx, |view, _| view.settings_open()));
    view.read_with(cx, |view, _| view.settings().clone())
}

fn click_scrolled_asset_directory(
    view: &Entity<WorkbenchView>,
    panel: &Entity<pica_ui::SettingsPanel>,
    cx: &mut VisualTestContext,
    expected_pane: usize,
    previously_active_pane: Option<usize>,
) {
    panel.update(cx, |panel, cx| {
        panel.set_plugin_enabled("note_media", true, cx);
        panel.select_section(pica_ui::settings::SettingsSection::Plugins, cx);
    });
    let window_width = if previously_active_pane.is_some() {
        1_200.0
    } else {
        720.0
    };
    cx.simulate_resize(size(px(window_width), px(280.0)));
    cx.update(|window, cx| window.render_frame(cx));

    let viewport = cx
        .debug_bounds("settings-content")
        .expect("settings content");
    let input = cx.update(|window, _| window.find_by_label("Media asset folder"));
    assert!(
        input.bounds().top() >= viewport.bottom(),
        "the small viewport must require scrolling to the input: {input:?}, viewport {viewport:?}"
    );

    cx.simulate_event(gpui::ScrollEvent {
        position: point(viewport.left() + px(5.0), viewport.center().y),
        delta: ScrollDelta::Pixels(point(
            px(0.0),
            viewport.center().y - input.bounds().center().y,
        )),
        ..Default::default()
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));

    let viewport = cx
        .debug_bounds("settings-content")
        .expect("settings content");
    let input = cx.update(|window, _| window.find_by_label("Media asset folder"));
    assert!(
        input.visible(),
        "the scrolled input is visible: {input:?}, viewport {viewport:?}"
    );
    assert!(
        input.bounds().top() >= viewport.top() && input.bounds().bottom() <= viewport.bottom(),
        "the whole input is inside the scrolled viewport: {input:?}, viewport {viewport:?}"
    );
    if let Some(previous) = previously_active_pane {
        view.update_in(cx, |view, window, cx| view.focus_pane(previous, window, cx));
        assert_eq!(
            view.read_with(cx, |view, _| view.active_pane_index()),
            Some(previous),
            "the settings pane is inactive before its input is clicked"
        );
        cx.update(|window, cx| window.render_frame(cx));
        let inactive_input = cx.update(|window, _| window.find_by_label("Media asset folder"));
        assert_eq!(
            inactive_input.bounds().top(),
            input.bounds().top(),
            "activating another pane preserved the settings scroll position"
        );
    }
    let before = input.bounds();
    cx.simulate_click(before.center(), Modifiers::none());
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));

    let field = panel.read_with(cx, |panel, _| panel.asset_directory().clone());
    assert_eq!(
        view.read_with(cx, |view, _| view.active_pane_index()),
        Some(expected_pane),
        "the click activated the settings pane"
    );
    assert!(
        cx.update(|window, cx| field.read(cx).focus_handle(cx).is_focused(window)),
        "the clicked Media asset folder input kept focus"
    );
    let after_click = cx.update(|window, _| window.find_by_label("Media asset folder"));
    assert_eq!(
        after_click.bounds().top(),
        before.top(),
        "clicking the input did not reset settings-content to the top"
    );

    #[cfg(target_os = "macos")]
    cx.simulate_keystrokes("cmd-a");
    #[cfg(not(target_os = "macos"))]
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("图片/附件🙂");
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    assert_eq!(
        field.read_with(cx, |field, cx| field.value(cx).to_string()),
        "图片/附件🙂"
    );
    assert_eq!(
        panel.read_with(cx, |panel, _| panel.draft().files.asset_directory.clone()),
        "图片/附件🙂"
    );
    assert!(
        cx.update(|window, cx| field.read(cx).focus_handle(cx).is_focused(window)),
        "typing left focus in the Media asset folder input"
    );
    let after_input = cx.update(|window, _| window.find_by_label("Media asset folder"));
    assert_eq!(
        after_input.bounds().top(),
        before.top(),
        "editing the input preserved the scroll position"
    );
}

fn field(
    panel: &Entity<pica_ui::SettingsPanel>,
    cx: &mut VisualTestContext,
    select: fn(&pica_ui::SettingsPanel) -> Entity<pica_ui::components::NumberInput>,
) -> Entity<pica_ui::components::NumberInput> {
    panel.read_with(cx, |panel, _| select(panel))
}

fn set_field(
    panel: &Entity<pica_ui::SettingsPanel>,
    cx: &mut VisualTestContext,
    select: fn(&pica_ui::SettingsPanel) -> Entity<pica_ui::components::NumberInput>,
    value: &str,
) {
    let field = field(panel, cx, select);
    cx.update(|window, cx| {
        field.update(cx, |field, cx| field.set_text(value.to_owned(), window, cx))
    });
}

fn field_text(
    panel: &Entity<pica_ui::SettingsPanel>,
    cx: &mut VisualTestContext,
    select: fn(&pica_ui::SettingsPanel) -> Entity<pica_ui::components::NumberInput>,
) -> String {
    field(panel, cx, select).read_with(cx, |field, _| field.value().to_string())
}

type TwoWindowFixture<'a> = (
    Entity<WorkbenchView>,
    Entity<WorkbenchView>,
    Entity<pica_ui::SettingsPanel>,
    Entity<pica_ui::SettingsPanel>,
    Entity<SettingsManager>,
    &'a mut VisualTestContext,
);

fn two_windows(cx: &mut TestAppContext, store: SettingsStore) -> TwoWindowFixture<'_> {
    cx.update(|cx| {
        pica_ui::components::init(cx);
        pica_ui::keymap::install(cx);
        pica_ui::shell::install_app_actions(cx);
        pica_ui::i18n::assume_system_languages(&["en"], cx);
        hold_locale();
        SettingsManager::install(store, cx);
    });
    let (first, cx) = cx.add_window_view(WorkbenchView::new);
    let first_panel = open(&first, cx);
    let (second, cx) = cx.add_window_view(WorkbenchView::new);
    let second_panel = open(&second, cx);
    let manager = first.read_with(cx, |view, _| view.settings_manager().clone());
    (first, second, first_panel, second_panel, manager, cx)
}

#[gpui::test]
fn settings_save_cancel_defaults_and_reload_keep_one_committed_value(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("settings.toml");
    let (view, cx) = app(cx, SettingsStore::load(&path));
    cx.dispatch_action(OpenSettings);
    let panel = view.read_with(cx, |view, _| view.settings().clone());
    assert_eq!(field_text(&panel, cx, |p| p.font_size().clone()), "16");

    panel.update(cx, |panel, cx| panel.set_theme(ThemeSetting::Dark, cx));
    set_field(&panel, cx, |p| p.font_size().clone(), "20");
    set_field(&panel, cx, |p| p.line_height().clone(), "1.8");
    set_field(&panel, cx, |p| p.paragraph_spacing().clone(), "12");
    set_field(&panel, cx, |p| p.leaf_spacing().clone(), "7");
    set_field(&panel, cx, |p| p.letter_spacing().clone(), "1.5");
    assert!(panel.update(cx, |panel, cx| panel.save(cx)));
    let manager = view.read_with(cx, |view, _| view.settings_manager().clone());
    let committed = manager.read_with(cx, |manager, _| manager.settings().clone());
    assert_eq!(committed.appearance.theme, ThemeSetting::Dark);
    assert_eq!(committed.typography.font_size, 20.0);
    assert_eq!(committed.typography.line_height, 1.8);
    assert_eq!(committed.typography.paragraph_spacing, 12.0);
    assert_eq!(committed.typography.leaf_spacing, 7.0);
    assert_eq!(committed.typography.letter_spacing, 1.5);
    assert_eq!(
        SettingsStore::load(&path).settings().clone(),
        committed.clone()
    );
    assert_eq!(
        cx.update(|_, cx| ThemeChoice::current(cx)),
        ThemeChoice::Dark
    );
    let theme = cx.update(|_, cx| Theme::current(cx));
    assert_eq!(theme.base_font_size, 20.0);
    assert_eq!(theme.line_height_ratio, 1.8);
    assert_eq!(theme.block_spacing, 12.0);
    assert_eq!(theme.leaf_spacing, 7.0);
    assert_eq!(theme.letter_spacing, 1.5);
    assert_eq!(
        panel.read_with(cx, |p, _| p.status().map(str::to_owned)),
        Some("Saved".to_owned())
    );

    panel.update(cx, |panel, cx| panel.set_theme(ThemeSetting::Light, cx));
    set_field(&panel, cx, |p| p.font_size().clone(), "22");
    panel.update_in(cx, |panel, window, cx| panel.cancel(window, cx));
    assert!(!view.read_with(cx, |view, _| view.settings_open()));
    assert_eq!(
        manager.read_with(cx, |m, _| m.settings().clone()),
        committed.clone()
    );
    assert_eq!(
        panel.read_with(cx, |p, _| p.draft_theme()),
        ThemeSetting::Dark
    );
    assert_eq!(field_text(&panel, cx, |p| p.font_size().clone()), "20");

    open(&view, cx);
    panel.update_in(cx, |panel, window, cx| panel.restore_defaults(window, cx));
    assert_eq!(
        panel.read_with(cx, |p, _| p.draft_theme()),
        ThemeSetting::Light
    );
    assert_eq!(field_text(&panel, cx, |p| p.font_size().clone()), "16");
    assert_eq!(
        manager.read_with(cx, |m, _| m.settings().clone()),
        committed.clone()
    );
    panel.update_in(cx, |panel, window, cx| panel.cancel(window, cx));
    assert_eq!(
        SettingsStore::load(&path).settings().clone(),
        committed.clone()
    );
}

#[gpui::test]
fn an_old_pandoc_path_is_dropped_on_load_and_never_comes_back(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().expect("tempdir");
    let settings_path = directory.path().join("settings.toml");
    std::fs::write(
        &settings_path,
        "version = 6\n[general]\nlanguage = 'zh-CN'\n[typography]\nfont_size = 19.0\n\
         [export]\npandoc_path = '/Users/someone/.local/bin/pandoc'\n",
    )
    .expect("old settings");
    let (view, cx) = app(cx, SettingsStore::load(&settings_path));
    let manager = view.read_with(cx, |view, _| view.settings_manager().clone());
    let loaded = manager.read_with(cx, |manager, _| manager.settings().clone());
    assert_eq!(loaded.typography.font_size, 19.0);
    assert_eq!(loaded.version, pica_settings::SETTINGS_VERSION);

    let panel = open(&view, cx);
    set_field(&panel, cx, |p| p.font_size().clone(), "20");
    assert!(panel.update(cx, |panel, cx| panel.save(cx)));
    let saved = std::fs::read_to_string(&settings_path).expect("saved settings");
    assert!(!saved.contains("pandoc"), "{saved}");
    assert!(!saved.contains("[export]"), "{saved}");
    assert!(saved.contains("font_size = 20.0"), "{saved}");
}

#[gpui::test]
fn the_settings_page_exposes_export_status_without_path_controls(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().expect("tempdir");
    let (view, cx) = app(
        cx,
        SettingsStore::load(directory.path().join("settings.toml")),
    );
    let panel = open(&view, cx);
    let titles: Vec<String> = panel.read_with(cx, |panel, _| {
        panel
            .visible_sections()
            .into_iter()
            .map(|section| format!("{section:?}"))
            .collect()
    });
    assert_eq!(
        titles,
        [
            "General",
            "Appearance",
            "Typography",
            "Editor",
            "Files",
            "Export",
            "Keybindings",
            "Plugins",
            "About"
        ]
    );
    panel.update(cx, |panel, cx| panel.set_query("pandoc".to_owned(), cx));
    assert!(panel.read_with(cx, |panel, _| {
        panel
            .visible_sections()
            .contains(&pica_ui::settings::SettingsSection::Export)
    }));
    panel.update(cx, |panel, cx| {
        panel.set_query("pandoc path".to_owned(), cx)
    });
    assert!(panel.read_with(cx, |panel, _| panel.visible_sections().is_empty()));
}

#[gpui::test]
fn invalid_settings_and_atomic_failures_never_replace_the_committed_value(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("settings.toml");
    let (view, cx) = app(cx, SettingsStore::load(&path));
    let panel = open(&view, cx);
    let manager = view.read_with(cx, |view, _| view.settings_manager().clone());
    let committed = manager.read_with(cx, |m, _| m.settings().clone());

    set_field(&panel, cx, |p| p.font_size().clone(), "1000");
    assert!(!panel.update(cx, |panel, cx| panel.save(cx)));
    assert!(
        panel
            .read_with(cx, |p, _| p.error().map(str::to_owned).unwrap_or_default())
            .contains("32")
    );
    assert_eq!(
        manager.read_with(cx, |m, _| m.settings().clone()),
        committed.clone()
    );
    assert!(!path.exists());

    set_field(&panel, cx, |p| p.font_size().clone(), "20");
    set_field(&panel, cx, |p| p.letter_spacing().clone(), "-0.1");
    assert!(!panel.update(cx, |panel, cx| panel.save(cx)));
    assert!(
        panel
            .read_with(cx, |p, _| p.error().map(str::to_owned).unwrap_or_default())
            .contains("typography.letter_spacing")
    );
    assert!(!path.exists());

    set_field(&panel, cx, |p| p.letter_spacing().clone(), "1");
    set_field(&panel, cx, |p| p.font_size().clone(), "not a number");
    assert!(!panel.update(cx, |panel, cx| panel.save(cx)));
    assert!(
        panel
            .read_with(cx, |p, _| p.error().map(str::to_owned).unwrap_or_default())
            .contains("number")
    );
    assert_eq!(
        manager.read_with(cx, |m, _| m.settings().clone()),
        committed.clone()
    );
    assert!(!path.exists());

    let parent = directory.path().join("not-a-directory");
    std::fs::write(&parent, "original bytes").expect("parent file");
    let (failed_view, cx) = app(cx, SettingsStore::load(parent.join("settings.toml")));
    let failed_panel = open(&failed_view, cx);
    let failed_manager = failed_view.read_with(cx, |v, _| v.settings_manager().clone());
    assert_eq!(
        failed_manager.read_with(cx, |m, _| m.store().notice().map(|n| n.kind)),
        Some(SettingsNoticeKind::Io)
    );
    set_field(&failed_panel, cx, |p| p.font_size().clone(), "20");
    assert!(!failed_panel.update(cx, |panel, cx| panel.save(cx)));
    assert!(failed_panel.read_with(cx, |p, _| p.error().is_some()));
    assert_eq!(
        failed_manager.read_with(cx, |m, _| m.settings().clone()),
        Settings::default()
    );
    assert_eq!(std::fs::read(&parent).expect("original"), b"original bytes");
}

#[gpui::test]
fn image_asset_directory_is_editable_validated_and_persisted(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("settings.toml");
    let (view, cx) = app(cx, SettingsStore::load(&path));
    let panel = open(&view, cx);
    let field = panel.read_with(cx, |panel, _| panel.asset_directory().clone());
    assert_eq!(
        field.read_with(cx, |field, cx| field.value(cx).to_string()),
        "assets"
    );

    cx.update(|window, cx| field.update(cx, |field, cx| field.set_text("../outside", window, cx)));
    assert!(!panel.update(cx, |panel, cx| panel.save(cx)));
    assert_eq!(
        panel.read_with(cx, |panel, _| panel.section()),
        pica_ui::settings::SettingsSection::Plugins
    );
    assert!(
        panel
            .read_with(cx, |panel, _| panel
                .error()
                .map(str::to_owned)
                .unwrap_or_default())
            .contains("files.asset_directory")
    );
    assert!(!path.exists());

    cx.update(|window, cx| field.update(cx, |field, cx| field.set_text("图片/附件", window, cx)));
    assert!(panel.update(cx, |panel, cx| panel.save(cx)));
    assert_eq!(
        SettingsStore::load(&path).settings().files.asset_directory,
        "图片/附件"
    );
    panel.update_in(cx, |panel, window, cx| panel.restore_defaults(window, cx));
    assert_eq!(
        field.read_with(cx, |field, cx| field.value(cx).to_string()),
        "assets"
    );
    panel.update_in(cx, |panel, window, cx| panel.cancel(window, cx));
    assert_eq!(
        field.read_with(cx, |field, cx| field.value(cx).to_string()),
        "图片/附件"
    );
}

#[gpui::test]
fn clicking_scrolled_asset_directory_preserves_focus_and_scroll(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().expect("tempdir");
    let (view, cx) = app(cx, SettingsStore::in_memory());
    view.update_in(cx, |view, window, cx| {
        view.open_folder(directory.path(), window, cx)
            .expect("folder");
    });
    cx.run_until_parked();
    let panel = open(&view, cx);
    assert_eq!(
        view.read_with(cx, |view, _| view.active_pane_index()),
        Some(0)
    );

    click_scrolled_asset_directory(&view, &panel, cx, 0, None);
}

#[gpui::test]
fn clicking_asset_directory_activates_an_inactive_settings_pane_without_stealing_focus(
    cx: &mut TestAppContext,
) {
    let directory = tempfile::tempdir().expect("tempdir");
    std::fs::write(directory.path().join("note.md"), "# Note\n").expect("document");
    let (view, cx) = app(cx, SettingsStore::in_memory());
    view.update_in(cx, |view, window, cx| {
        view.open_folder(directory.path(), window, cx)
            .expect("folder");
        view.open_file_named("note.md", window, cx)
            .expect("document");
        view.split_right(window, cx);
    });
    cx.run_until_parked();
    let panel = open(&view, cx);
    assert_eq!(
        view.read_with(cx, |view, _| view.active_pane_index()),
        Some(1)
    );
    click_scrolled_asset_directory(&view, &panel, cx, 1, Some(0));
}

#[gpui::test]
fn opening_and_switching_to_settings_focuses_search(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().expect("tempdir");
    std::fs::write(directory.path().join("note.md"), "# Note\n").expect("document");
    let (view, cx) = app(cx, SettingsStore::in_memory());
    view.update_in(cx, |view, window, cx| {
        view.open_folder(directory.path(), window, cx)
            .expect("folder");
        view.open_file_named("note.md", window, cx)
            .expect("document");
    });
    cx.run_until_parked();
    let panel = open(&view, cx);
    let search = panel.read_with(cx, |panel, _| panel.search().clone());
    cx.update(|window, cx| window.render_frame(cx));
    assert!(
        cx.update(|window, cx| search.read(cx).focus_handle(cx).is_focused(window)),
        "opening Settings focused search"
    );

    cx.update(|window, cx| {
        window.click((gpui::ElementId::from(("tab", 0usize)), "0".to_owned()), cx);
    });
    cx.run_until_parked();
    assert!(!view.read_with(cx, |view, _| view.settings_open()));
    assert!(
        !cx.update(|window, cx| search.read(cx).focus_handle(cx).is_focused(window)),
        "the document tab took focus from settings search"
    );

    cx.update(|window, cx| {
        window.click((gpui::ElementId::from(("tab", 0usize)), "1".to_owned()), cx);
    });
    cx.run_until_parked();
    assert!(view.read_with(cx, |view, _| view.settings_open()));
    assert!(
        cx.update(|window, cx| search.read(cx).focus_handle(cx).is_focused(window)),
        "switching back to Settings restored search focus"
    );
}

#[gpui::test]
fn auto_save_is_on_by_default_and_its_choices_are_saved(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("settings.toml");
    let (view, cx) = app(cx, SettingsStore::load(&path));
    let panel = open(&view, cx);
    let files =
        |cx: &mut VisualTestContext| panel.read_with(cx, |panel, _| panel.draft().files.clone());
    assert_eq!(files(cx).auto_save, AutoSaveMode::AfterDelay);
    assert_eq!(files(cx).auto_save_delay_ms, 1_000);

    panel.update(cx, |panel, cx| {
        panel.select_section(pica_ui::settings::SettingsSection::Files, cx);
    });
    for mode in [
        AutoSaveMode::AfterDelay,
        AutoSaveMode::Off,
        AutoSaveMode::OnFocusChange,
    ] {
        panel.update(cx, |panel, cx| panel.set_auto_save(mode, cx));
        cx.update(|window, cx| window.render_frame(cx));
    }
    panel.update(cx, |panel, cx| panel.set_auto_save_delay(5_000, cx));
    assert!(panel.update(cx, |panel, cx| panel.save(cx)));
    let saved = SettingsStore::load(&path).settings().files.clone();
    assert_eq!(saved.auto_save, AutoSaveMode::OnFocusChange);
    assert_eq!(saved.auto_save_delay_ms, 5_000);

    panel.update(cx, |panel, cx| panel.set_auto_save_delay(10, cx));
    assert!(!panel.update(cx, |panel, cx| panel.save(cx)));
    assert!(
        panel
            .read_with(cx, |panel, _| panel.error().map(str::to_owned))
            .is_some_and(|error| error.contains("files.auto_save_delay_ms"))
    );
}

#[gpui::test]
fn two_windows_share_saved_settings_and_theme_actions(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("settings.toml");
    cx.update(|cx| {
        pica_ui::components::init(cx);
        pica_ui::keymap::install(cx);
        pica_ui::i18n::assume_system_languages(&["en"], cx);
        hold_locale();
        SettingsManager::install(SettingsStore::load(&path), cx);
    });
    let (first, cx) = cx.add_window_view(WorkbenchView::new);
    let first_panel = open(&first, cx);
    let (second, cx) = cx.add_window_view(WorkbenchView::new);
    let second_panel = open(&second, cx);
    let first_manager = first.read_with(cx, |v, _| v.settings_manager().clone());
    let second_manager = second.read_with(cx, |v, _| v.settings_manager().clone());
    assert_eq!(first_manager, second_manager);

    second_panel.update(cx, |panel, cx| panel.set_theme(ThemeSetting::Dark, cx));
    set_field(&second_panel, cx, |p| p.font_size().clone(), "19");
    set_field(&second_panel, cx, |p| p.line_height().clone(), "1.9");
    set_field(&second_panel, cx, |p| p.leaf_spacing().clone(), "8");
    set_field(&second_panel, cx, |p| p.letter_spacing().clone(), "2");
    assert!(second_panel.update(cx, |panel, cx| panel.save(cx)));
    assert_eq!(
        first_panel.read_with(cx, |p, _| p.draft_theme()),
        ThemeSetting::Dark
    );
    assert_eq!(
        field_text(&first_panel, cx, |p| p.font_size().clone()),
        "19"
    );
    assert_eq!(
        field_text(&first_panel, cx, |p| p.line_height().clone()),
        "1.9"
    );
    assert_eq!(
        field_text(&first_panel, cx, |p| p.leaf_spacing().clone()),
        "8"
    );
    assert_eq!(
        field_text(&first_panel, cx, |p| p.letter_spacing().clone()),
        "2"
    );
    assert_eq!(
        first_manager.read_with(cx, |m, _| m.settings().typography.font_size),
        19.0
    );

    cx.dispatch_action(ToggleTheme);
    cx.run_until_parked();
    assert_eq!(
        first_manager.read_with(cx, |m, _| m.settings().appearance.theme),
        ThemeSetting::Light
    );
    assert_eq!(
        first_panel.read_with(cx, |p, _| p.draft_theme()),
        ThemeSetting::Light
    );
    assert_eq!(
        second_panel.read_with(cx, |p, _| p.draft_theme()),
        ThemeSetting::Light
    );
    assert_eq!(
        SettingsStore::load(&path)
            .settings()
            .clone()
            .appearance
            .theme,
        ThemeSetting::Light
    );
}

#[gpui::test]
fn dirty_drafts_merge_nonconflicting_fields_from_another_window(cx: &mut TestAppContext) {
    let (_first, _second, first, second, manager, cx) = two_windows(cx, SettingsStore::in_memory());
    set_field(&first, cx, |p| p.font_size().clone(), "20");
    set_field(&second, cx, |p| p.line_height().clone(), "1.9");
    assert!(second.update(cx, |panel, cx| panel.save(cx)));

    assert_eq!(field_text(&first, cx, |p| p.font_size().clone()), "20");
    assert_eq!(field_text(&first, cx, |p| p.line_height().clone()), "1.9");
    assert!(!first.read_with(cx, |panel, _| panel.has_conflict()));
    assert_eq!(
        first.read_with(cx, |panel, _| panel.status().map(str::to_owned)),
        None
    );
    manager.read_with(cx, |manager, _| {
        assert_eq!(manager.settings().typography.font_size, 16.0);
        assert_eq!(manager.settings().typography.line_height, 1.9);
        assert_eq!(manager.applied(), manager.settings());
    });

    assert!(first.update(cx, |panel, cx| panel.save(cx)));
    assert_eq!(field_text(&second, cx, |p| p.font_size().clone()), "20");
    assert_eq!(field_text(&second, cx, |p| p.line_height().clone()), "1.9");
    manager.read_with(cx, |manager, _| {
        assert_eq!(manager.settings().typography.font_size, 20.0);
        assert_eq!(manager.settings().typography.line_height, 1.9);
        assert_eq!(manager.applied(), manager.settings());
    });
}

#[gpui::test]
fn same_field_conflicts_keep_the_unsaved_value_and_show_a_warning(cx: &mut TestAppContext) {
    let (_first, _second, first, second, manager, cx) = two_windows(cx, SettingsStore::in_memory());
    set_field(&second, cx, |p| p.font_size().clone(), "24");
    set_field(&first, cx, |p| p.font_size().clone(), "20");
    assert!(first.update(cx, |panel, cx| panel.save(cx)));

    assert_eq!(field_text(&second, cx, |p| p.font_size().clone()), "24");
    assert!(second.read_with(cx, |panel, _| panel.has_conflict()));
    assert_eq!(
        second.read_with(cx, |panel, _| panel.status().map(str::to_owned)),
        None
    );
    assert!(!first.read_with(cx, |panel, _| panel.has_conflict()));
    manager.read_with(cx, |manager, _| {
        assert_eq!(manager.settings().typography.font_size, 20.0);
        assert_eq!(manager.applied(), manager.settings());
    });

    cx.update(|window, cx| window.render_frame(cx));
    let message = "Another window changed the same setting. Your unsaved values were kept. Save to overwrite the other change, or Cancel to reload the saved settings.";
    let selector = Box::leak(format!("settings-conflict:{message}").into_boxed_str());
    assert!(cx.debug_bounds(selector).is_some());

    assert!(second.update(cx, |panel, cx| panel.save(cx)));
    assert!(!second.read_with(cx, |panel, _| panel.has_conflict()));
    assert_eq!(
        second.read_with(cx, |panel, _| panel.status().map(str::to_owned)),
        Some("Saved".to_owned())
    );
    assert_eq!(field_text(&first, cx, |p| p.font_size().clone()), "24");
    manager.read_with(cx, |manager, _| {
        assert_eq!(manager.settings().typography.font_size, 24.0);
        assert_eq!(manager.applied(), manager.settings());
    });
}

#[gpui::test]
fn malformed_dirty_text_survives_a_conflicting_external_save(cx: &mut TestAppContext) {
    let (_first, _second, first, second, manager, cx) = two_windows(cx, SettingsStore::in_memory());
    set_field(&second, cx, |p| p.font_size().clone(), "not a number");
    set_field(&first, cx, |p| p.font_size().clone(), "20");
    assert!(first.update(cx, |panel, cx| panel.save(cx)));

    let input = field(&second, cx, |p| p.font_size().clone());
    assert!(input.read_with(cx, |input, _| input.error().is_some()));
    assert_eq!(input.read_with(cx, |input, _| input.value()), 16.0);
    assert!(second.read_with(cx, |panel, _| panel.has_conflict()));
    assert!(!second.update(cx, |panel, cx| panel.save(cx)));
    assert!(input.read_with(cx, |input, _| input.error().is_some()));
    assert_eq!(input.read_with(cx, |input, _| input.value()), 16.0);
    manager.read_with(cx, |manager, _| {
        assert_eq!(manager.settings().typography.font_size, 20.0);
    });

    second.update_in(cx, |panel, window, cx| panel.reload(window, cx));
    assert_eq!(field_text(&second, cx, |p| p.font_size().clone()), "20");
    assert!(!second.read_with(cx, |panel, _| panel.has_conflict()));
}

#[gpui::test]
fn preview_cancellation_is_limited_to_the_latest_owner(cx: &mut TestAppContext) {
    let (first_view, _second, first, second, manager, cx) =
        two_windows(cx, SettingsStore::in_memory());
    first.update(cx, |panel, cx| panel.set_theme(ThemeSetting::Dark, cx));
    assert_eq!(
        manager.read_with(cx, |manager, _| manager.preview_owner()),
        Some(first.entity_id())
    );
    second.update(cx, |panel, cx| panel.set_theme(ThemeSetting::Dark, cx));
    assert_eq!(
        manager.read_with(cx, |manager, _| manager.preview_owner()),
        Some(second.entity_id()),
        "the latest preview takes ownership even when the values match"
    );

    first.update_in(cx, |panel, window, cx| panel.reload(window, cx));
    assert_eq!(
        cx.update(|_, cx| ThemeChoice::current(cx)),
        ThemeChoice::Dark
    );
    first.update_in(cx, |panel, window, cx| panel.cancel(window, cx));
    assert!(!first_view.read_with(cx, |view, _| view.settings_open()));
    assert_eq!(
        manager.read_with(cx, |manager, _| manager.preview_owner()),
        Some(second.entity_id())
    );
    assert_eq!(
        cx.update(|_, cx| ThemeChoice::current(cx)),
        ThemeChoice::Dark
    );
    assert_eq!(
        second.read_with(cx, |panel, _| panel.draft_theme()),
        ThemeSetting::Dark
    );

    second.update_in(cx, |panel, window, cx| panel.reload(window, cx));
    assert_eq!(
        manager.read_with(cx, |manager, _| manager.preview_owner()),
        None
    );
    assert_eq!(
        cx.update(|_, cx| ThemeChoice::current(cx)),
        ThemeChoice::Light
    );
    manager.read_with(cx, |manager, _| {
        assert_eq!(manager.applied(), manager.settings())
    });
}

#[gpui::test]
fn zoom_commits_merge_without_taking_a_conflicting_dirty_font_size(cx: &mut TestAppContext) {
    let (_first, _second, first, second, manager, cx) = two_windows(cx, SettingsStore::in_memory());
    set_field(&second, cx, |p| p.font_size().clone(), "24");
    set_field(&second, cx, |p| p.line_height().clone(), "1.9");
    cx.dispatch_action(ZoomIn);

    assert_eq!(field_text(&second, cx, |p| p.font_size().clone()), "24");
    assert_eq!(field_text(&second, cx, |p| p.line_height().clone()), "1.9");
    assert!(second.read_with(cx, |panel, _| panel.has_conflict()));
    assert_eq!(field_text(&first, cx, |p| p.font_size().clone()), "25");
    manager.read_with(cx, |manager, _| {
        assert_eq!(manager.settings().typography.font_size, 25.0);
        assert_eq!(manager.settings().typography.line_height, 1.6);
        assert_eq!(manager.applied().typography.font_size, 25.0);
        assert_eq!(manager.applied().typography.line_height, 1.9);
    });

    assert!(second.update(cx, |panel, cx| panel.save(cx)));
    assert!(!second.read_with(cx, |panel, _| panel.has_conflict()));
    manager.read_with(cx, |manager, _| {
        assert_eq!(manager.settings().typography.font_size, 24.0);
        assert_eq!(manager.settings().typography.line_height, 1.9);
        assert_eq!(manager.applied(), manager.settings());
    });
}

#[gpui::test]
fn zooming_a_preview_to_the_committed_value_still_updates_the_ui(cx: &mut TestAppContext) {
    let (_first, _second, first, second, manager, cx) = two_windows(cx, SettingsStore::in_memory());
    set_field(&first, cx, |p| p.font_size().clone(), "17");
    assert!(first.update(cx, |panel, cx| panel.save(cx)));
    set_field(&first, cx, |p| p.font_size().clone(), "16");
    manager.read_with(cx, |manager, _| {
        assert_eq!(manager.settings().typography.font_size, 17.0);
        assert_eq!(manager.applied().typography.font_size, 16.0);
    });
    assert_eq!(cx.update(|_, cx| Theme::current(cx)).base_font_size, 16.0);

    // The second window has focus. Its zoom lands exactly on the committed
    // value, so only the preview changes; that still requires an event/paint.
    cx.dispatch_action(ZoomIn);
    manager.read_with(cx, |manager, _| {
        assert_eq!(manager.settings().typography.font_size, 17.0);
        assert_eq!(manager.applied().typography.font_size, 17.0);
        assert_eq!(manager.preview_owner(), Some(first.entity_id()));
    });
    assert_eq!(cx.update(|_, cx| Theme::current(cx)).base_font_size, 17.0);
    assert_eq!(field_text(&first, cx, |p| p.font_size().clone()), "16");
    assert_eq!(field_text(&second, cx, |p| p.font_size().clone()), "17");
    assert!(!first.read_with(cx, |panel, _| panel.has_conflict()));
}

#[gpui::test]
fn draft_previews_do_not_persist_and_cancel_restores_committed_metrics(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("settings.toml");
    let (view, cx) = app(cx, SettingsStore::load(&path));
    let panel = open(&view, cx);
    let manager = view.read_with(cx, |view, _| view.settings_manager().clone());

    panel.update(cx, |panel, cx| panel.set_theme(ThemeSetting::Dark, cx));
    set_field(&panel, cx, |p| p.font_size().clone(), "22");
    set_field(&panel, cx, |p| p.line_height().clone(), "1.9");
    assert_eq!(
        cx.update(|_, cx| ThemeChoice::current(cx)),
        ThemeChoice::Dark
    );
    assert_eq!(cx.update(|_, cx| Theme::current(cx)).base_font_size, 22.0);
    assert_eq!(
        manager.read_with(cx, |m, _| m.settings().clone()),
        Settings::default()
    );
    assert!(!path.exists(), "previews must not write settings");

    let slider = panel.read_with(cx, |p, _| p.font_size_slider().clone());
    slider.update_in(cx, |slider, window, cx| {
        slider.set_value(1000.0, window, cx);
    });
    assert_eq!(slider.read_with(cx, |slider, cx| slider.value(cx)), 32.0);
    slider.update_in(cx, |slider, window, cx| {
        slider.set_value(-1000.0, window, cx);
    });
    assert_eq!(slider.read_with(cx, |slider, cx| slider.value(cx)), 10.0);

    panel.update_in(cx, |panel, window, cx| {
        panel.restore_field(0, window, cx);
    });
    assert_eq!(field_text(&panel, cx, |p| p.font_size().clone()), "16");
    assert_eq!(field_text(&panel, cx, |p| p.line_height().clone()), "1.9");
    assert_eq!(cx.update(|_, cx| Theme::current(cx)).base_font_size, 16.0);
    assert_eq!(cx.update(|_, cx| Theme::current(cx)).line_height_ratio, 1.9);
    assert_eq!(
        cx.update(|_, cx| Theme::current(cx)).shell.ui_font_size,
        13.0
    );

    panel.update_in(cx, |panel, window, cx| panel.cancel(window, cx));
    assert!(!view.read_with(cx, |view, _| view.settings_open()));
    assert_eq!(
        cx.update(|_, cx| ThemeChoice::current(cx)),
        ThemeChoice::Light
    );
    assert_eq!(cx.update(|_, cx| Theme::current(cx)).line_height_ratio, 1.6);
    assert_eq!(
        manager.read_with(cx, |m, _| m.settings().clone()),
        Settings::default()
    );
    assert!(!path.exists());
}

#[gpui::test]
fn a_real_slider_click_updates_the_input_draft_and_editor_preview(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("settings.toml");
    let (view, cx) = app(cx, SettingsStore::load(&path));
    let panel = open(&view, cx);
    panel.update(cx, |panel, cx| {
        panel.select_section(pica_ui::settings::SettingsSection::Typography, cx);
        panel.set_query("without changing window controls".to_owned(), cx);
    });
    cx.update(|window, cx| window.render_frame(cx));
    let midpoint = cx.update(|window, _| {
        let track = window.find("slider-bar-container").bounds();
        gpui::point(track.left() + track.size.width * 0.5, track.center().y)
    });
    cx.simulate_click(midpoint, gpui::Modifiers::none());
    cx.run_until_parked();

    assert_eq!(field_text(&panel, cx, |p| p.font_size().clone()), "21");
    assert_eq!(
        panel.read_with(cx, |p, _| p.draft().typography.font_size),
        21.0
    );
    assert_eq!(cx.update(|_, cx| Theme::current(cx)).base_font_size, 21.0);
    let manager = view.read_with(cx, |view, _| view.settings_manager().clone());
    assert_eq!(
        manager.read_with(cx, |m, _| m.settings().typography.font_size),
        16.0
    );
    assert!(!path.exists());
}

#[gpui::test]
fn settings_search_filters_names_and_descriptions(cx: &mut TestAppContext) {
    let (view, cx) = app(cx, SettingsStore::in_memory());
    let panel = open(&view, cx);
    panel.update(cx, |panel, cx| {
        panel.set_query("letter spacing".to_owned(), cx);
    });
    assert_eq!(
        panel.read_with(cx, |panel, _| panel.visible_sections()),
        [pica_ui::settings::SettingsSection::Typography]
    );
    assert_eq!(
        panel.read_with(cx, |panel, _| panel.section()),
        pica_ui::settings::SettingsSection::Typography
    );

    panel.update(cx, |panel, cx| {
        panel.set_query("language of menus".to_owned(), cx);
    });
    assert_eq!(
        panel.read_with(cx, |panel, _| panel.visible_sections()),
        [pica_ui::settings::SettingsSection::General]
    );
    assert_eq!(
        panel.read_with(cx, |panel, _| panel.section()),
        pica_ui::settings::SettingsSection::General
    );
    panel.update(cx, |panel, cx| {
        panel.set_query("no setting matches this".to_owned(), cx);
    });
    assert!(panel.read_with(cx, |panel, _| panel.visible_sections().is_empty()));
}

#[gpui::test]
fn number_fields_save_with_enter_and_cancel_preview_with_escape(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("settings.toml");
    let (view, cx) = app(cx, SettingsStore::load(&path));
    let panel = open(&view, cx);
    let search = panel.read_with(cx, |panel, _| panel.search().clone());
    cx.update(|window, cx| window.render_frame(cx));
    assert!(cx.update(|window, cx| search.focus_handle(cx).is_focused(window)));
    cx.simulate_keystrokes("tab");
    assert!(!cx.update(|window, cx| search.focus_handle(cx).is_focused(window)));
    cx.simulate_keystrokes("shift-tab");
    assert!(cx.update(|window, cx| search.focus_handle(cx).is_focused(window)));

    panel.update(cx, |panel, cx| {
        panel.select_section(pica_ui::settings::SettingsSection::Typography, cx);
    });
    let input = field(&panel, cx, |p| p.font_size().clone());
    cx.update(|window, cx| {
        input.update(cx, |input, cx| {
            input.set_text("20".to_owned(), window, cx);
            input.focus(window, cx);
        });
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(
        SettingsStore::load(&path).settings().typography.font_size,
        20.0
    );

    cx.update(|window, cx| {
        input.update(cx, |input, cx| {
            input.set_text("24".to_owned(), window, cx);
            input.focus(window, cx);
        });
    });
    assert_eq!(cx.update(|_, cx| Theme::current(cx)).base_font_size, 24.0);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!view.read_with(cx, |view, _| view.settings_open()));
    assert_eq!(cx.update(|_, cx| Theme::current(cx)).base_font_size, 20.0);
    assert_eq!(
        SettingsStore::load(&path).settings().typography.font_size,
        20.0
    );
}

#[gpui::test]
fn escape_cancels_from_a_theme_segment_and_system_theme_is_available(cx: &mut TestAppContext) {
    let (view, cx) = app(cx, SettingsStore::in_memory());
    let panel = open(&view, cx);
    panel.update(cx, |panel, cx| {
        panel.select_section(pica_ui::settings::SettingsSection::Appearance, cx);
        panel.set_theme(ThemeSetting::System, cx);
    });
    assert_eq!(
        panel.read_with(cx, |panel, _| panel.draft_theme()),
        ThemeSetting::System
    );
    assert_eq!(
        cx.update(|_, cx| ThemeChoice::current(cx)),
        ThemeChoice::Light,
        "the test platform reports a light system appearance"
    );

    cx.update(|window, cx| window.render_frame(cx));
    cx.update(|window, cx| window.click(pica_ui::components::SegmentedControl::option_id(1), cx));
    cx.run_until_parked();
    assert_eq!(
        cx.update(|_, cx| ThemeChoice::current(cx)),
        ThemeChoice::Dark
    );
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!view.read_with(cx, |view, _| view.settings_open()));
    assert_eq!(
        cx.update(|_, cx| ThemeChoice::current(cx)),
        ThemeChoice::Light
    );
}

#[gpui::test]
fn docked_settings_and_the_real_editor_preview_stay_visible_with_the_document(
    cx: &mut TestAppContext,
) {
    let directory = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        directory.path().join("note.md"),
        "# Editor\n\n正文 🙂 $x^2$\n",
    )
    .expect("document");
    let (view, cx) = app(cx, SettingsStore::in_memory());
    view.update_in(cx, |view, window, cx| {
        view.open_folder(directory.path(), window, cx)
            .expect("folder");
        view.open_file_named("note.md", window, cx)
            .expect("document");
        view.open_settings(window, cx);
    });
    let panel = view.read_with(cx, |view, _| view.settings().clone());
    panel.update(cx, |panel, cx| {
        panel.select_section(pica_ui::settings::SettingsSection::Typography, cx);
    });
    cx.update(|window, cx| window.render_frame(cx));
    let editor = cx
        .debug_bounds("pane-editor-0")
        .expect("editor remains laid out");
    assert!(editor.size.width > px(0.0));
    assert!(cx.debug_bounds("settings-content").is_some());
    assert!(cx.debug_bounds("settings-typography-preview").is_some());
    assert!(panel.read_with(cx, |panel, _| panel.typography_preview().is_some()));
}

/// The component layer's window root rescales `rem` every frame to size its
/// own controls. Workbench text that sets no size, such as the settings form
/// labels, must keep its size anyway (regression: it shrank by 7% when the
/// workbench moved under that root).
#[gpui::test]
fn settings_text_keeps_its_size_when_the_component_rem_changes(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().expect("tempdir");
    let store = SettingsStore::load(directory.path().join("settings.toml"));
    cx.update(|cx| {
        pica_ui::keymap::install(cx);
        // Labels below are English: "follow the system" (the default, and
        // what Reset restores) must not depend on this machine's language.
        pica_ui::i18n::assume_system_languages(&["en"], cx);
        hold_locale();
        SettingsManager::install(store, cx);
        pica_ui::components::init(cx);
    });
    let slot: Rc<RefCell<Option<Entity<WorkbenchView>>>> = Rc::default();
    let out = Rc::clone(&slot);
    let (_, cx) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|cx| WorkbenchView::new(window, cx));
        *out.borrow_mut() = Some(view.clone());
        pica_ui::components::window_root(view, window, cx)
    });
    cx.simulate_resize(size(px(900.0), px(650.0)));
    let view = slot.borrow_mut().take().expect("the workbench was built");
    let panel = open(&view, cx);
    panel.update(cx, |panel, cx| {
        panel.select_section(pica_ui::settings::SettingsSection::Typography, cx);
    });

    let measure = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| window.render_frame(cx));
        let rem = cx.update(|window, _| window.rem_size());
        let label = cx
            .debug_bounds("settings-label-Body font size")
            .expect("the label is drawn");
        (rem, label.size.height)
    };
    let (rem, height) = measure(cx);
    assert!(height > px(0.0));
    cx.update(|_, cx| ComponentTheme::global_mut(cx).font_size = rem * 2.0);
    let (scaled_rem, scaled_height) = measure(cx);
    assert_eq!(scaled_rem, rem * 2.0, "the component root rescaled rem");
    assert_eq!(scaled_height, height, "the label kept its size");
}

#[gpui::test]
fn git_push_command_switches_saves_reloads_and_resets(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("settings.toml");
    let (view, cx) = app(cx, SettingsStore::load(&path));
    let panel = open(&view, cx);
    panel.update(cx, |panel, cx| {
        panel.select_section(pica_ui::settings::SettingsSection::Git, cx);
        panel.set_push_command(pica_settings::PushCommand::SendPack, cx);
    });
    assert!(panel.update(cx, |panel, cx| panel.save(cx)));
    assert_eq!(
        SettingsStore::load(&path).settings().git.push_command,
        pica_settings::PushCommand::SendPack,
    );

    panel.update(cx, |panel, cx| {
        panel.set_push_command(pica_settings::PushCommand::Push, cx);
    });
    assert!(panel.update(cx, |panel, cx| panel.save(cx)));
    assert_eq!(
        SettingsStore::load(&path).settings().git.push_command,
        pica_settings::PushCommand::Push,
    );
}

#[gpui::test]
fn mcp_permissions_apply_on_save_to_current_and_new_workspaces(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().expect("tempdir");
    let settings_path = directory.path().join("settings.toml");
    let workspace = directory.path().join("笔记 🙂");
    std::fs::create_dir(&workspace).expect("workspace");
    let (view, cx) = app(cx, SettingsStore::load(&settings_path));
    view.update_in(cx, |view, window, cx| {
        view.open_folder(&workspace, window, cx).expect("folder");
    });
    let model = view.read_with(cx, |view, _| view.model().cloned().expect("model"));
    assert_eq!(
        model.read_with(cx, |model, _| model.server().mode()),
        pica_mcp::WriteMode::ReviewRequired
    );

    let panel = open(&view, cx);
    panel.update(cx, |panel, cx| {
        panel.set_query("live mcp".to_owned(), cx);
        panel.select_section(pica_ui::settings::SettingsSection::Plugins, cx);
    });
    cx.update(|window, cx| window.render_frame(cx));
    panel.update(cx, |panel, cx| panel.set_mcp_enabled(true, cx));
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    let viewport = cx
        .debug_bounds("settings-content")
        .expect("settings content");
    let auto_apply =
        cx.update(|window, _| window.find(pica_ui::components::SegmentedControl::option_id(2)));
    cx.simulate_event(gpui::ScrollEvent {
        position: point(viewport.left() + px(5.0), viewport.center().y),
        delta: ScrollDelta::Pixels(point(
            px(0.0),
            viewport.center().y - auto_apply.bounds().center().y,
        )),
        ..Default::default()
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    let auto_apply =
        cx.update(|window, _| window.find(pica_ui::components::SegmentedControl::option_id(2)));
    assert!(auto_apply.visible(), "{auto_apply:?}");
    cx.update(|window, cx| window.click(pica_ui::components::SegmentedControl::option_id(2), cx));
    cx.run_until_parked();
    assert_eq!(
        model.read_with(cx, |model, _| model.server().mode()),
        pica_mcp::WriteMode::ReviewRequired,
        "an unsaved draft must not change the live policy"
    );
    assert!(panel.update(cx, |panel, cx| panel.save(cx)));
    assert_eq!(
        model.read_with(cx, |model, _| model.server().mode()),
        pica_mcp::WriteMode::AutoApply,
        "Save changes the existing desktop server"
    );
    let saved = SettingsStore::load(&settings_path);
    assert!(saved.settings().plugins.enabled("live_mcp"));
    assert_eq!(
        saved.settings().mcp.write_mode,
        pica_settings::McpWriteMode::AutoApply
    );

    let second = directory.path().join("第二个工作区");
    std::fs::create_dir(&second).expect("second workspace");
    view.update_in(cx, |view, window, cx| {
        view.open_folder(&second, window, cx)
            .expect("second folder");
    });
    let second_model = view.read_with(cx, |view, _| view.model().cloned().expect("new model"));
    assert_eq!(
        second_model.read_with(cx, |model, _| model.server().mode()),
        pica_mcp::WriteMode::AutoApply,
        "a workspace opened after Save starts with the persisted policy"
    );
}

#[cfg(unix)]
#[gpui::test]
fn mcp_client_configs_escape_real_paths_and_copy_to_the_clipboard(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().expect("tempdir");
    let workspace = directory.path().join("笔记 🙂/quoted \"inbox\"");
    std::fs::create_dir_all(&workspace).expect("workspace");
    let workspace = workspace.canonicalize().expect("canonical workspace");
    let cli = directory.path().join("Pica \"测试\"/pica");
    let (view, cx) = app(cx, SettingsStore::in_memory());
    let panel = open(&view, cx);
    panel.update(cx, |panel, cx| {
        panel.set_mcp_workspace(Some(workspace.clone()), cx);
        panel.set_mcp_cli_path(Some(cli.clone()), cx);
        panel.set_mcp_write_mode(pica_settings::McpWriteMode::AutoApply, cx);
    });

    let live = panel.read_with(cx, |panel, _| panel.live_mcp_config().expect("Live config"));
    let live: serde_json::Value = serde_json::from_str(&live).expect("Live JSON");
    assert_eq!(live["command"], cli.to_str().expect("UTF-8 CLI"));
    let live_args = live["args"].as_array().expect("Live args");
    assert_eq!(live_args[2], workspace.to_str().expect("UTF-8 workspace"));
    assert!(live_args.iter().any(|arg| arg == "--live"));
    assert!(!live_args.iter().any(|arg| arg == "--mode"));
    assert!(panel.update(cx, |panel, cx| panel.copy_live_mcp_config(cx)));
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        panel.read_with(cx, |panel, _| panel.live_mcp_config())
    );

    let headless = panel.read_with(cx, |panel, _| {
        panel.headless_mcp_config().expect("Headless config")
    });
    let headless: serde_json::Value = serde_json::from_str(&headless).expect("Headless JSON");
    let headless_args = headless["args"].as_array().expect("Headless args");
    assert!(headless_args.iter().any(|arg| arg == "--headless"));
    assert!(!headless_args.iter().any(|arg| arg == "--live"));
    assert!(
        headless_args
            .windows(2)
            .any(|pair| pair[0] == "--mode" && pair[1] == "auto-apply")
    );
    assert!(panel.update(cx, |panel, cx| panel.copy_headless_mcp_config(cx)));
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        panel.read_with(cx, |panel, _| panel.headless_mcp_config())
    );
}

#[gpui::test]
fn the_default_markdown_view_is_searchable_and_saved_from_the_editor_page(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("settings directory");
    let file = dir.path().join("settings.toml");
    let (view, visual) = app(cx, SettingsStore::load(&file));
    let panel = open(&view, visual);
    panel.update(visual, |panel, cx| {
        panel.set_query("Default Markdown view".to_owned(), cx)
    });
    visual.run_until_parked();
    visual.update(|window, cx| window.render_frame(cx));
    let source = visual.update(|window, _| window.find_by_label("Source").bounds().center());
    visual.simulate_click(source, Modifiers::default());
    visual.update(|window, cx| window.click("settings-save", cx));
    assert_eq!(
        SettingsStore::load(&file)
            .settings()
            .editor
            .default_markdown_view,
        pica_settings::MarkdownViewMode::Source
    );
}

#[cfg(unix)]
#[gpui::test]
fn live_credentials_commit_immediately_and_review_policy_waits_for_save(cx: &mut TestAppContext) {
    fn click_credential_control(id: gpui::SharedString, cx: &mut VisualTestContext) {
        cx.update(|window, cx| window.render_frame(cx));
        let target = cx.update(|window, _| window.find(id.clone()));
        if !target.visible() {
            let viewport = cx
                .debug_bounds("settings-content")
                .expect("settings content");
            cx.simulate_event(gpui::ScrollEvent {
                position: point(viewport.left() + px(5.0), viewport.center().y),
                delta: ScrollDelta::Pixels(point(
                    px(0.0),
                    viewport.center().y - target.bounds().center().y,
                )),
                ..Default::default()
            });
            cx.run_until_parked();
            cx.update(|window, cx| window.render_frame(cx));
        }
        cx.update(|window, cx| window.click(id, cx));
        cx.run_until_parked();
    }

    let directory = tempfile::tempdir().expect("tempdir");
    let settings_path = directory.path().join("settings.toml");
    let workspace = directory.path().join("工作区 🙂");
    std::fs::create_dir(&workspace).expect("workspace");
    let (view, cx) = app(cx, SettingsStore::load(&settings_path));
    cx.simulate_resize(size(px(900.0), px(980.0)));
    view.update_in(cx, |view, window, cx| {
        view.open_folder(&workspace, window, cx).expect("workspace");
    });
    let model = view.read_with(cx, |view, _| view.model().cloned().expect("model"));
    let panel = open(&view, cx);
    panel.update(cx, |panel, cx| {
        panel.set_query("live mcp".to_owned(), cx);
        panel.select_section(pica_ui::settings::SettingsSection::Plugins, cx);
        panel.set_mcp_enabled(true, cx);
        panel.set_mcp_agent_review(true, cx);
    });
    click_credential_control("settings-mcp-register-reviewer".into(), cx);
    let credential = cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .expect("one-time copy");
    let stored = SettingsStore::load(&settings_path);
    let agent = stored
        .settings()
        .mcp
        .credentials
        .authenticate(&credential)
        .expect("verifier");
    assert_eq!(agent.role(), pica_settings::AgentRole::Reviewer);
    assert!(!stored.settings().mcp.allow_agent_review);
    assert!(!model.read_with(cx, |model, _| model.server().agent_review_enabled()));
    let contents = std::fs::read_to_string(&settings_path).expect("saved settings");
    assert!(!contents.contains(credential.split_once('.').expect("credential shape").1));
    assert!(panel.update(cx, |panel, cx| panel.save(cx)));
    assert!(model.read_with(cx, |model, _| model.server().agent_review_enabled()));

    let revoke = gpui::SharedString::from(format!("settings-mcp-revoke-{}", agent.fingerprint()));
    click_credential_control(revoke, cx);
    let stored = SettingsStore::load(&settings_path);
    assert!(
        stored
            .settings()
            .mcp
            .credentials
            .authenticate(&credential)
            .is_none()
    );
}
