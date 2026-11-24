//! Settings page and application-wide persistence/synchronization tests.

#![allow(
    clippy::expect_used,
    reason = "integration test crates do not inherit the lib test allowances"
)]

use gpui::{Entity, TestAppContext, VisualTestContext};
use pica_settings::{Settings, SettingsNoticeKind, SettingsStore, ThemeSetting};
use pica_ui::keymap::{OpenSettings, ToggleTheme};
use pica_ui::{SettingsManager, Theme, ThemeChoice, WorkbenchView};

fn app(
    cx: &mut TestAppContext,
    store: SettingsStore,
) -> (Entity<WorkbenchView>, &mut VisualTestContext) {
    cx.update(|cx| {
        pica_ui::keymap::install(cx);
        SettingsManager::install(store, cx);
    });
    let (view, visual) = cx.add_window_view(WorkbenchView::new);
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

fn field(
    panel: &Entity<pica_ui::SettingsPanel>,
    cx: &mut VisualTestContext,
    select: fn(&pica_ui::SettingsPanel) -> Entity<pica_ui::shell::text_field::TextField>,
) -> Entity<pica_ui::shell::text_field::TextField> {
    panel.read_with(cx, |panel, _| select(panel))
}

fn set_field(
    panel: &Entity<pica_ui::SettingsPanel>,
    cx: &mut VisualTestContext,
    select: fn(&pica_ui::SettingsPanel) -> Entity<pica_ui::shell::text_field::TextField>,
    value: &str,
) {
    field(panel, cx, select).update(cx, |field, cx| field.set_text(value, cx));
}

fn field_text(
    panel: &Entity<pica_ui::SettingsPanel>,
    cx: &mut VisualTestContext,
    select: fn(&pica_ui::SettingsPanel) -> Entity<pica_ui::shell::text_field::TextField>,
) -> String {
    field(panel, cx, select).read_with(cx, |field, _| field.text().to_owned())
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
    assert_eq!(committed.theme, ThemeSetting::Dark);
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
    panel.update(cx, |panel, cx| panel.cancel(cx));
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
    panel.update(cx, |panel, cx| panel.restore_defaults(cx));
    assert_eq!(
        panel.read_with(cx, |p, _| p.draft_theme()),
        ThemeSetting::Light
    );
    assert_eq!(field_text(&panel, cx, |p| p.font_size().clone()), "16");
    assert_eq!(
        manager.read_with(cx, |m, _| m.settings().clone()),
        committed.clone()
    );
    panel.update(cx, |panel, cx| panel.cancel(cx));
    assert_eq!(
        SettingsStore::load(&path).settings().clone(),
        committed.clone()
    );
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
fn two_windows_share_saved_settings_and_theme_actions(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().expect("tempdir");
    let path = directory.path().join("settings.toml");
    cx.update(|cx| {
        pica_ui::keymap::install(cx);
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
        first_manager.read_with(cx, |m, _| m.settings().theme),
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
        SettingsStore::load(&path).settings().clone().theme,
        ThemeSetting::Light
    );
}
