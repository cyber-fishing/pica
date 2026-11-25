//! Settings page and application-wide persistence/synchronization tests.

#![allow(
    clippy::expect_used,
    reason = "integration test crates do not inherit the lib test allowances"
)]

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext, px, size};
use gpui_kit::component::Theme as ComponentTheme;
use gpui_kit::test::TestWindowExt as _;
use pica_settings::{Settings, SettingsNoticeKind, SettingsStore, ThemeSetting};
use pica_ui::keymap::{OpenSettings, ToggleTheme};
use pica_ui::{SettingsManager, Theme, ThemeChoice, WorkbenchView};

fn app(
    cx: &mut TestAppContext,
    store: SettingsStore,
) -> (Entity<WorkbenchView>, &mut VisualTestContext) {
    cx.update(|cx| {
        pica_ui::components::init(cx);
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
    select: fn(&pica_ui::SettingsPanel) -> Entity<pica_ui::components::TextInput>,
) -> Entity<pica_ui::components::TextInput> {
    panel.read_with(cx, |panel, _| select(panel))
}

fn set_field(
    panel: &Entity<pica_ui::SettingsPanel>,
    cx: &mut VisualTestContext,
    select: fn(&pica_ui::SettingsPanel) -> Entity<pica_ui::components::TextInput>,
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
    select: fn(&pica_ui::SettingsPanel) -> Entity<pica_ui::components::TextInput>,
) -> String {
    field(panel, cx, select).read_with(cx, |field, cx| field.value(cx).to_string())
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
        pica_ui::components::init(cx);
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
    open(&view, cx);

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
