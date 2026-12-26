#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use rune::{ElementInfo, Env, Key, KeyEvent, Runtime};
use tempfile::tempdir;

use super::*;
use crate::test_support::{has_live_key, live_element};

fn session() -> SharedSettings {
    Rc::new(RefCell::new(SettingsSession::in_memory()))
}

fn panel(owner: &str, session: &SharedSettings) -> SettingsPanel {
    SettingsPanel::new(owner, Rc::clone(session))
}

#[test]
fn theme_preference_resolves_explicitly_and_through_the_system() {
    assert!(!resolved_dark(ThemeSetting::Light, true));
    assert!(!resolved_dark(ThemeSetting::Light, false));
    assert!(resolved_dark(ThemeSetting::Dark, true));
    assert!(resolved_dark(ThemeSetting::Dark, false));
    assert!(resolved_dark(ThemeSetting::System, true));
    assert!(!resolved_dark(ThemeSetting::System, false));
}

#[test]
fn workbench_theme_uses_the_resolved_palette_and_typography() {
    let mut settings = Settings::default();
    settings.typography.font_size = 20.0;
    settings.typography.line_height = 2.0;
    settings.typography.letter_spacing = 1.5;

    let light = workbench_theme(&settings, true);
    assert_eq!(light.paper, WorkbenchTheme::new(false).paper);
    assert_eq!(light.source.size, 20.0);
    assert_eq!(light.source.line_px(), 40.0);
    assert_eq!(light.source.tracking, 1.5);
    assert_eq!(light.ui.size, 13.0 * 20.0 / FONT_SIZE_DEFAULT);

    settings.appearance.theme = ThemeSetting::Dark;
    assert_eq!(
        workbench_theme(&settings, false).canvas,
        WorkbenchTheme::new(true).canvas
    );

    settings.appearance.theme = ThemeSetting::System;
    assert_eq!(
        workbench_theme(&settings, true).canvas,
        WorkbenchTheme::new(true).canvas
    );
    assert_eq!(
        workbench_theme(&settings, false).canvas,
        WorkbenchTheme::new(false).canvas
    );
}

#[test]
fn a_valid_draft_previews_and_saves_through_the_store() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("settings.toml");
    let session = Rc::new(RefCell::new(SettingsSession::load(&path)));
    let mut panel = panel("main", &session);

    panel
        .number_state_mut(TypographyField::FontSize)
        .edit_mut()
        .replace_text("20");
    assert!(panel.preview_draft());
    assert_eq!(session.borrow().applied().typography.font_size, 20.0);
    assert_eq!(session.borrow().settings().typography.font_size, 16.0);
    assert_eq!(session.borrow().preview_owner(), Some("main"));
    assert!(panel.dirty());

    assert!(panel.save());
    assert_eq!(session.borrow().settings().typography.font_size, 20.0);
    assert_eq!(session.borrow().preview_owner(), None);
    assert_eq!(panel.status(), Some("Settings saved."));
    assert!(!panel.dirty());
    assert_eq!(
        SettingsStore::load(&path).settings().typography.font_size,
        20.0
    );
}

#[test]
fn an_out_of_range_draft_is_rejected_by_pica_settings_validation() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("settings.toml");
    let session = Rc::new(RefCell::new(SettingsSession::load(&path)));
    let mut panel = panel("main", &session);
    let committed = session.borrow().settings().clone();

    panel
        .number_state_mut(TypographyField::FontSize)
        .edit_mut()
        .replace_text("40");
    assert!(!panel.preview_draft());
    let error = panel.error().unwrap().to_owned();
    assert!(error.contains("typography.font_size"), "{error}");
    assert_eq!(session.borrow().applied(), &committed);
    assert_eq!(session.borrow().preview_owner(), None);

    assert!(!panel.save());
    assert_eq!(session.borrow().settings(), &committed);
    assert!(
        !path.exists(),
        "a rejected draft never creates the settings file"
    );
}

#[test]
fn non_numeric_and_non_finite_text_are_rejected() {
    let session = session();
    let mut panel = panel("main", &session);

    panel
        .number_state_mut(TypographyField::LineHeight)
        .edit_mut()
        .replace_text("wide");
    assert!(!panel.preview_draft());
    assert!(panel.error().is_some_and(
        |error| error.contains("typography.line_height") && error.contains("must be a number")
    ));

    panel
        .number_state_mut(TypographyField::LineHeight)
        .edit_mut()
        .replace_text("NaN");
    assert!(!panel.preview_draft());
    assert!(
        panel
            .error()
            .is_some_and(|error| error.contains("typography.line_height"))
    );
    assert_eq!(session.borrow().preview_owner(), None);
}

#[test]
fn preview_ownership_transfers_and_only_the_owner_can_cancel() {
    let session = session();
    let mut first = panel("workspace-1", &session);
    let mut second = panel("workspace-2", &session);

    assert!(first.set_theme(ThemeSetting::Dark));
    assert_eq!(session.borrow().preview_owner(), Some("workspace-1"));
    assert_eq!(
        session.borrow().applied().appearance.theme,
        ThemeSetting::Dark
    );

    assert!(second.set_theme(ThemeSetting::System));
    assert_eq!(session.borrow().preview_owner(), Some("workspace-2"));
    first.reload();
    assert_eq!(session.borrow().preview_owner(), Some("workspace-2"));
    assert_eq!(
        session.borrow().applied().appearance.theme,
        ThemeSetting::System
    );

    second.reload();
    assert_eq!(session.borrow().preview_owner(), None);
    assert_eq!(
        session.borrow().applied().appearance.theme,
        Settings::default().appearance.theme
    );
}

#[test]
fn passive_settings_do_not_revert_another_windows_changes() {
    let shared = session();
    let mut first = panel("first", &shared);
    let mut other = panel("other", &shared);
    other.set_open(true);
    assert!(first.set_theme(ThemeSetting::Dark));
    assert!(first.save());
    assert!(!other.dirty());
    assert!(other.poll());
    assert_eq!(other.draft().appearance.theme, ThemeSetting::Dark);
    other.set_open(false);
    assert_eq!(
        shared.borrow().settings().appearance.theme,
        ThemeSetting::Dark
    );

    other.set_open(true);
    other.set_accent(AccentPalette::Coral);
    first.set_theme(ThemeSetting::Light);
    assert!(first.save());
    first.create_prompt_template();
    assert!(other.save());
    let session = shared.borrow();
    assert_eq!(session.settings().appearance.theme, ThemeSetting::Light);
    assert_eq!(session.settings().appearance.accent, AccentPalette::Coral);
    assert!(
        session
            .settings()
            .ai_prompts
            .find("custom-template")
            .is_some()
    );
}

#[test]
fn immediate_prompt_save_preserves_unsaved_preview() {
    let shared = session();
    let mut editor = panel("editor", &shared);
    let mut templates = panel("templates", &shared);
    assert!(editor.set_theme(ThemeSetting::Dark));
    assert!(templates.create_prompt_template());
    assert_eq!(shared.borrow().preview_owner(), Some("editor"));
    assert_eq!(
        shared.borrow().applied().appearance.theme,
        ThemeSetting::Dark
    );
    assert!(
        shared
            .borrow()
            .applied()
            .ai_prompts
            .find("custom-template")
            .is_some()
    );
    assert!(editor.create_prompt_template());
    assert_ne!(
        editor.prompt_form().selected_id,
        templates.prompt_form().selected_id
    );
    editor.reload();
    assert!(editor.draft().ai_prompts.find("custom-template").is_some());
    assert_eq!(
        editor.draft().appearance.theme,
        Settings::default().appearance.theme
    );
}

#[test]
fn cancelling_a_shortcut_conflict_keeps_the_existing_binding() {
    use pica_workbench::actions::{FORMAT_DOCUMENT_ID, TOGGLE_PROJECTION_ID};
    let mut p = panel("main", &session());
    p.set_active_section(SettingsSection::Keybindings);
    let chord = p.keybindings().chord(FORMAT_DOCUMENT_ID).unwrap().clone();
    p.recorder_state_mut(TOGGLE_PROJECTION_ID).begin();
    assert!(
        p.rebind_action(TOGGLE_PROJECTION_ID, chord.clone())
            .is_err()
    );
    assert_eq!(
        p.pending_keybinding_conflict().unwrap().2,
        FORMAT_DOCUMENT_ID
    );
    p.clear_keybinding_conflict();
    assert!(!p.is_recording_shortcut());
    assert!(p.pending_keybinding_conflict().is_none());
    assert_eq!(p.keybindings().chord(FORMAT_DOCUMENT_ID), Some(&chord));
}

#[test]
fn stale_recorders_and_hidden_filters_do_not_capture_navigation() {
    let mut p = panel("main", &session());
    p.set_open(true);
    p.set_active_section(SettingsSection::Keybindings);
    p.recorder_state_mut("editor.format_document").begin();
    assert!(p.is_recording_shortcut());
    p.search_edit().replace_text("feishu");
    p.sync_active_section_for_search();
    assert!(!p.is_recording_shortcut());
    assert_eq!(p.effective_section(), Some(SettingsSection::Plugins));
    p.set_active_section(SettingsSection::Statistics);
    assert_eq!(p.effective_section(), Some(SettingsSection::Statistics));
    assert!(p.search_query().is_empty());
    p.search_edit().replace_text("invalid-no-matches");
    p.set_open(false);
    p.set_open(true);
    assert_eq!(p.effective_section(), Some(SettingsSection::Statistics));
}

struct App {
    panel: SettingsPanel,
}

fn app_view(state: &App, cx: &mut Cx<App>) -> El {
    view(&state.panel, cx, |state| &mut state.panel)
}

fn runtime(panel: SettingsPanel) -> Runtime<App> {
    let mut runtime = Runtime::new(App { panel }, app_view, (960.0, 760.0), Env::new(true, 1.0));
    runtime.frame(0.0);
    runtime
}

fn element(runtime: &Runtime<App>, key: &str) -> ElementInfo {
    live_element(runtime, key)
}

/// Runs queued handlers, then lets colour and layout springs settle so
/// assertions see the presented end state instead of a transition frame.
fn settle(runtime: &mut Runtime<App>) {
    runtime.frame(1.0 / 60.0);
    runtime.settle_all();
    runtime.frame(1.0 / 60.0);
}

fn mounted_section_cards(runtime: &Runtime<App>) -> Vec<String> {
    runtime
        .elements()
        .into_iter()
        .filter_map(|el| {
            (!el.exiting)
                .then_some(el.key)
                .flatten()
                .filter(|k| k.starts_with("settings-card-"))
        })
        .collect()
}

#[test]
fn settings_filters_apply_all_terms_to_the_same_visible_row() {
    let mut rt = runtime(panel("main", &session()));
    for (query, show, hide) in [
        (
            "插件 FEISHU",
            "settings-plugin-card-feishu",
            "settings-plugin-card-github",
        ),
        (
            "快捷键 format_document",
            "settings-kb-row-editor.format_document",
            "settings-kb-row-workspace.search",
        ),
        (
            "plugins lark",
            "settings-plugin-card-feishu",
            "settings-plugins-layer0",
        ),
        (
            "mermaid feishu",
            "settings-search-empty",
            "settings-card-plugins",
        ),
    ] {
        rt.state.panel.search_edit().replace_text(query);
        rt.state.panel.sync_active_section_for_search();
        rt.invalidate();
        settle(&mut rt);
        assert!(has_live_key(&rt, show), "{query} missing {show}");
        assert!(!has_live_key(&rt, hide), "{query} still shows {hide}");
    }
}

#[test]
fn invalid_delay_is_revealed_on_save_and_does_not_block_other_autosave_modes() {
    let mut p = panel("main", &session());
    p.set_auto_save_mode(pica_settings::AutoSaveMode::AfterDelay);
    p.core_form_mut()
        .auto_save_delay
        .edit_mut()
        .replace_text("1.5");
    p.search_edit().replace_text("appearance");
    let mut rt = runtime(p);
    assert!(has_live_key(&rt, SETTINGS_SAVE_KEY));
    rt.click(SETTINGS_SAVE_KEY);
    settle(&mut rt);
    assert!(has_live_key(&rt, "settings-autosave-delay-ms-error"));
    assert!(element(&rt, "settings-autosave-delay-ms/value/input").focused);
    rt.state
        .panel
        .set_auto_save_mode(pica_settings::AutoSaveMode::Off);
    assert!(rt.state.panel.save());
    assert_eq!(
        rt.state.panel.committed().files.auto_save_delay_ms,
        Settings::default().files.auto_save_delay_ms
    );
}

#[test]
fn view_selects_dark_saves_and_repaints_with_rune_tokens() {
    let session = session();
    let mut runtime = runtime(panel("main", &session));
    assert_eq!(
        runtime.state.panel.active_section(),
        SettingsSection::Appearance
    );
    assert_eq!(element(&runtime, THEME_GROUP_KEY).role, "radiogroup");
    assert_eq!(
        element(&runtime, SETTINGS_PANEL_KEY).fill,
        WorkbenchTheme::new(false).canvas
    );

    runtime.click(THEME_DARK_KEY);
    settle(&mut runtime);
    assert_eq!(
        runtime.state.panel.draft().appearance.theme,
        ThemeSetting::Dark
    );
    assert_eq!(
        element(&runtime, SETTINGS_PANEL_KEY).fill,
        WorkbenchTheme::new(true).canvas
    );
    assert_eq!(session.borrow().preview_owner(), Some("main"));

    runtime.click(SETTINGS_SAVE_KEY);
    settle(&mut runtime);
    assert_eq!(
        session.borrow().settings().appearance.theme,
        ThemeSetting::Dark
    );
    assert_eq!(session.borrow().preview_owner(), None);
    assert_eq!(runtime.state.panel.status(), Some("Settings saved."));
    assert_eq!(element(&runtime, SETTINGS_MESSAGE_KEY).role, "status");
}

#[test]
fn view_follows_the_system_choice_and_shows_the_typography_preview() {
    let session = session();
    let mut runtime = runtime(panel("main", &session));
    runtime.click("settings-theme-group/segment0");
    settle(&mut runtime);
    assert_eq!(
        runtime.state.panel.draft().appearance.theme,
        ThemeSetting::System
    );
    assert_eq!(
        element(&runtime, SETTINGS_PANEL_KEY).fill,
        WorkbenchTheme::new(true).canvas,
        "the headless host reports a dark system appearance"
    );

    // Typography preview lives on its concrete Typography section (not an aggregate page).
    assert!(!has_live_key(&runtime, TYPOGRAPHY_SAMPLE_KEY));
    runtime.click("settings-nav-typography");
    settle(&mut runtime);
    let sample = element(&runtime, TYPOGRAPHY_SAMPLE_KEY);
    assert_eq!(sample.text.as_deref(), Some(TYPOGRAPHY_SAMPLE));
    assert_eq!(
        sample.text_style.map(|style| style.size),
        Some(runtime.state.panel.applied_settings().typography.font_size)
    );
}

#[test]
fn view_rejects_invalid_short_text_through_rune_events() {
    let session = session();
    let mut p = panel("main", &session);
    p.set_active_section(SettingsSection::Typography);
    let mut runtime = runtime(p);
    runtime
        .state
        .panel
        .number_state_mut(TypographyField::FontSize)
        .edit_mut()
        .replace_text("");
    runtime.invalidate();
    runtime.frame(0.0);

    runtime.click("settings-font-size/value/input");
    runtime.key(KeyEvent::from(Key::Text("0".to_owned())));
    settle(&mut runtime);

    // Inline SettingItem alert surfaces invalid out-of-range input immediately while
    // applied & committed settings remain untouched.
    assert!(has_live_key(&runtime, "settings-font-size-error"));
    assert_eq!(element(&runtime, "settings-font-size-error").role, "alert");
    assert_eq!(session.borrow().applied().typography.font_size, 16.0);
    assert_eq!(session.borrow().preview_owner(), None);

    // Clicking Save with invalid text still focused rejects via pica-settings instead of
    // silently clamping and persisting, leaving committed settings uncorrupted.
    runtime.click(SETTINGS_SAVE_KEY);
    settle(&mut runtime);
    let message = element(&runtime, SETTINGS_MESSAGE_KEY);
    assert_eq!(message.role, "alert");
    assert!(
        message
            .text
            .as_deref()
            .is_some_and(|text| text.contains("typography.font_size"))
    );
    assert_eq!(session.borrow().settings().typography.font_size, 16.0);
    assert!(
        runtime
            .state
            .panel
            .error()
            .is_some_and(|error| error.contains("typography.font_size"))
    );
}

#[test]
fn all_settings_aggregate_page_is_removed_in_en_and_zh_and_search_stays_single_section() {
    for locale in [crate::i18n::ENGLISH, crate::i18n::SIMPLIFIED_CHINESE] {
        let _locale_guard = crate::i18n::with_test_locale(locale);
        let session = session();
        let mut rt = runtime(panel("main", &session));

        assert!(!has_live_key(&rt, "settings-nav-all"));
        assert!(!has_live_key(&rt, "settings-nav-ai-prompts"));
        for el in rt.elements() {
            if let Some(txt) = el.text.as_deref() {
                assert!(
                    !txt.contains("All settings")
                        && !txt.contains("全部设置")
                        && !txt.contains("所有设置"),
                    "unexpected aggregate page label {txt:?} in locale {locale:?}"
                );
            }
        }
        assert_eq!(
            mounted_section_cards(&rt),
            vec!["settings-card-appearance".to_owned()],
            "Settings must render strictly one concrete section card at a time"
        );

        // Clicking across concrete sections always mounts at most one section card.
        for (nav_key, card_key) in [
            ("settings-nav-general", "settings-card-general"),
            ("settings-nav-editor", "settings-card-editor"),
            ("settings-nav-files", "settings-card-files"),
            ("settings-nav-typography", "settings-card-typography"),
            ("settings-nav-plugins", "settings-card-plugins"),
        ] {
            rt.click(nav_key);
            settle(&mut rt);
            assert_eq!(mounted_section_cards(&rt), vec![card_key.to_owned()]);
        }

        // Live search jumps directly to a concrete matching section (never flattens multiple sections).
        rt.state.panel.search_edit().replace_text("pandoc");
        rt.state.panel.sync_active_section_for_search();
        rt.invalidate();
        settle(&mut rt);
        assert_eq!(rt.state.panel.active_section(), SettingsSection::About);
        assert_eq!(
            mounted_section_cards(&rt),
            vec!["settings-card-about".to_owned()]
        );

        // Non-matching search shows the empty state rather than re-flattening all sections.
        rt.state
            .panel
            .search_edit()
            .replace_text("zzzz-no-such-setting-xyz");
        rt.state.panel.sync_active_section_for_search();
        rt.invalidate();
        settle(&mut rt);
        assert_eq!(rt.state.panel.effective_section(), None);
        assert!(has_live_key(&rt, "settings-search-empty"));
        assert_eq!(
            mounted_section_cards(&rt),
            vec!["settings-card-empty".to_owned()]
        );
        rt.click("settings-clear-search");
        settle(&mut rt);
        assert!(rt.state.panel.search_query().is_empty());
        assert!(!has_live_key(&rt, "settings-clear-search"));
        assert!(has_live_key(&rt, "settings-nav-statistics"));
    }
}

#[test]
fn disabled_backup_section_falls_back_deterministically_to_general() {
    let session = session();
    let mut p = panel("main", &session);

    // Enable Backup & Sync -> Backup section is reachable and visible.
    assert!(p.set_plugin_enabled(pica_workbench::plugins::ids::BACKUP_SYNC, true));
    p.set_active_section(SettingsSection::Backup);
    assert_eq!(p.active_section(), SettingsSection::Backup);

    // Disable Backup & Sync while viewing Backup -> deterministic fallback to General.
    assert!(p.set_plugin_enabled(pica_workbench::plugins::ids::BACKUP_SYNC, false));
    assert_eq!(p.active_section(), SettingsSection::General);

    // Attempting to deep-link to disabled Backup also falls back to General.
    p.set_active_section(SettingsSection::Backup);
    assert_eq!(p.active_section(), SettingsSection::General);

    let rt = runtime(p);
    assert!(!has_live_key(&rt, "settings-nav-backup"));
    assert_eq!(
        mounted_section_cards(&rt),
        vec!["settings-card-general".to_owned()]
    );
}

#[test]
fn ai_prompts_plugin_defaults_off_and_gates_settings_section() {
    let session = session();
    let mut p = panel("main", &session);

    // Defaults to OFF and deep-linking falls back deterministically to General.
    assert!(
        !p.draft()
            .plugins
            .enabled(pica_workbench::plugins::ids::AI_PROMPTS)
    );
    p.set_active_section(SettingsSection::AiPrompts);
    assert_eq!(p.active_section(), SettingsSection::General);
    let mut rt = runtime(p);
    assert!(!has_live_key(&rt, "settings-nav-ai-prompts"));

    // Enabling ai_prompts exposes the nav item and Plugins quick-jump button.
    assert!(
        rt.state
            .panel
            .set_plugin_enabled(pica_workbench::plugins::ids::AI_PROMPTS, true)
    );
    rt.state.panel.set_active_section(SettingsSection::Plugins);
    rt.invalidate();
    settle(&mut rt);
    assert!(has_live_key(&rt, "settings-nav-ai-prompts"));

    rt.state.panel.search_edit().replace_text("ai_prompts");
    rt.invalidate();
    settle(&mut rt);
    assert!(has_live_key(&rt, "settings-plugin-open-ai-prompts"));

    rt.click("settings-plugin-open-ai-prompts");
    settle(&mut rt);
    assert!(rt.state.panel.search_query().is_empty());
    assert_eq!(rt.state.panel.active_section(), SettingsSection::AiPrompts);
    assert_eq!(
        mounted_section_cards(&rt),
        vec!["settings-card-ai-prompts".to_owned()]
    );

    // Disabling ai_prompts while viewing AiPrompts falls back cleanly to General.
    assert!(
        rt.state
            .panel
            .set_plugin_enabled(pica_workbench::plugins::ids::AI_PROMPTS, false)
    );
    rt.invalidate();
    settle(&mut rt);
    assert_eq!(rt.state.panel.active_section(), SettingsSection::General);
    assert!(!has_live_key(&rt, "settings-nav-ai-prompts"));
    assert_eq!(
        mounted_section_cards(&rt),
        vec!["settings-card-general".to_owned()]
    );
}

#[test]
fn unified_setting_items_handle_boolean_segmented_number_field_disabled_reason_and_cancel() {
    let _locale_guard = crate::i18n::with_test_locale(crate::i18n::ENGLISH);

    let directory = tempdir().unwrap();
    let path = directory.path().join("settings.toml");
    let session = session_at(&path);
    let mut rt = runtime(panel("main", &session));

    // 1. SegmentedControl keyboard navigation on Appearance theme (starts Light = segment1).
    rt.click("settings-theme-group/segment1");
    settle(&mut rt);
    assert_eq!(rt.state.panel.draft().appearance.theme, ThemeSetting::Light);
    rt.key(KeyEvent::from(Key::Right));
    settle(&mut rt);
    assert_eq!(rt.state.panel.draft().appearance.theme, ThemeSetting::Dark);
    rt.key(KeyEvent::from(Key::Home));
    settle(&mut rt);
    assert_eq!(
        rt.state.panel.draft().appearance.theme,
        ThemeSetting::System
    );
    // Cancel reverts previewed draft without touching committed settings.
    rt.click(SETTINGS_CANCEL_KEY);
    settle(&mut rt);
    assert_eq!(
        rt.state.panel.draft().appearance.theme,
        Settings::default().appearance.theme
    );

    // 2. Boolean pica_switch + SegmentedControls on General.
    rt.click("settings-nav-general");
    settle(&mut rt);
    let tray = element(&rt, "settings-show-tray-icon");
    assert_eq!(tray.role, "switch");
    let initial_tray = rt.state.panel.draft().general.show_tray_icon;
    rt.click("settings-show-tray-icon");
    settle(&mut rt);
    assert_eq!(rt.state.panel.draft().general.show_tray_icon, !initial_tray);
    assert_eq!(
        session.borrow().settings().general.show_tray_icon,
        initial_tray,
        "draft preview must not mutate committed settings until Save"
    );
    rt.click(SETTINGS_CANCEL_KEY);
    settle(&mut rt);
    assert_eq!(rt.state.panel.draft().general.show_tray_icon, initial_tray);

    // 3. NumberField on Typography: stepper buttons, keyboard Up/PageUp, decimal step,
    //    invalid text protection, and cross-Studio Body Font Size vertical slice!
    rt.click("settings-nav-typography");
    settle(&mut rt);
    assert_eq!(
        element(&rt, "settings-font-size/value/input").role,
        "spinbutton"
    );
    rt.click("settings-font-size/stepper/increment");
    settle(&mut rt);
    assert_eq!(rt.state.panel.draft().typography.font_size, 17.0);
    assert_eq!(session.borrow().applied().typography.font_size, 17.0);
    assert_eq!(session.borrow().settings().typography.font_size, 16.0);

    rt.click("settings-font-size/stepper/decrement");
    settle(&mut rt);
    assert_eq!(rt.state.panel.draft().typography.font_size, 16.0);

    // Keyboard Up (+1) and PageUp (+2 per TypographyField::FontSize spec) on spinbutton.
    rt.click("settings-font-size/value/input");
    settle(&mut rt);
    rt.key(KeyEvent::from(Key::Up));
    settle(&mut rt);
    assert_eq!(rt.state.panel.draft().typography.font_size, 17.0);
    rt.key(KeyEvent::from(Key::PageUp));
    settle(&mut rt);
    assert_eq!(rt.state.panel.draft().typography.font_size, 19.0);

    // Decimal NumberField (`settings-line-height`, step 0.05).
    rt.click("settings-line-height/stepper/increment");
    settle(&mut rt);
    assert!((rt.state.panel.draft().typography.line_height - 1.65).abs() < 1e-4);

    // Ordinary Typography stays in Settings and links cleanly to Syntax Studio
    // without duplicating an inline Style Customizer body-size field.
    assert!(has_live_key(
        &rt,
        "settings-open-syntax-studio-from-typography"
    ));
    assert!(!has_live_key(
        &rt,
        "settings-style-body-size/stepper/increment"
    ));
    let body_rect = element(&rt, SETTINGS_BODY_KEY).rect;
    let body_cx = body_rect[0] + body_rect[2] * 0.5;
    let body_cy = body_rect[1] + body_rect[3] * 0.5;

    // Scroll back up to `settings-font-size/value/input` before direct-typing test.
    for _ in 0..24 {
        let target = element(&rt, "settings-font-size/value/input").rect;
        if target[1] >= body_rect[1] + 8.0
            && target[1] + target[3] <= body_rect[1] + body_rect[3] - 8.0
        {
            break;
        }
        rt.wheel(body_cx, body_cy, 120.0);
        settle(&mut rt);
    }

    // Out-of-range direct typing via real Rune Key::Text events + Enter clamps cleanly
    // to max (32.0) in preview only, without touching committed settings.
    rt.state
        .panel
        .number_state_mut(TypographyField::FontSize)
        .edit_mut()
        .replace_text("");
    rt.invalidate();
    settle(&mut rt);
    rt.click("settings-font-size/value/input");
    rt.key(KeyEvent::from(Key::Text("999".to_owned())));
    settle(&mut rt);
    assert!(has_live_key(&rt, "settings-font-size-error"));
    rt.key(KeyEvent::from(Key::Enter));
    settle(&mut rt);
    assert_eq!(rt.state.panel.draft().typography.font_size, 32.0);
    assert_eq!(session.borrow().settings().typography.font_size, 16.0);

    // Typing non-numeric text shows inline alert without corrupting committed settings.
    rt.state
        .panel
        .number_state_mut(TypographyField::FontSize)
        .edit_mut()
        .replace_text("abc");
    rt.invalidate();
    settle(&mut rt);
    assert!(has_live_key(&rt, "settings-font-size-error"));
    assert_eq!(session.borrow().settings().typography.font_size, 16.0);
    rt.click(SETTINGS_CANCEL_KEY);
    settle(&mut rt);
    assert_eq!(rt.state.panel.draft().typography.font_size, 16.0);
    assert!(!has_live_key(&rt, "settings-font-size-error"));

    // 4. Files section: disabled state + explicit disabled reason when AutoSave is Off,
    //    integer NumberField rejecting decimals & clamping when AutoSave is AfterDelay.
    rt.click("settings-nav-files");
    settle(&mut rt);
    rt.click("settings-autosave-group/segment0"); // Off
    settle(&mut rt);
    assert!(has_live_key(
        &rt,
        "settings-autosave-delay-ms-disabled-reason"
    ));

    rt.click("settings-autosave-group/segment1"); // AfterDelay
    settle(&mut rt);
    assert!(!has_live_key(
        &rt,
        "settings-autosave-delay-ms-disabled-reason"
    ));

    // Step auto-save delay by +500 ms (default 1000 -> 1500).
    let default_delay = Settings::default().files.auto_save_delay_ms;
    rt.click("settings-autosave-delay-ms/stepper/increment");
    settle(&mut rt);
    assert_eq!(
        rt.state.panel.draft().files.auto_save_delay_ms,
        default_delay + 500
    );

    // Typing decimal text into integer field surfaces invalid-integer error and leaves committed intact.
    rt.state
        .panel
        .core_form_mut()
        .auto_save_delay
        .edit_mut()
        .replace_text("1500.5");
    rt.invalidate();
    settle(&mut rt);
    assert!(has_live_key(&rt, "settings-autosave-delay-ms-error"));
    assert!(!rt.state.panel.save());
    assert_eq!(
        session.borrow().settings().files.auto_save_delay_ms,
        default_delay
    );

    // Valid integer input saves cleanly to settings.toml.
    rt.state
        .panel
        .core_form_mut()
        .auto_save_delay
        .set_value(Some(2500.0));
    assert!(rt.state.panel.preview_draft());
    assert!(rt.state.panel.save());
    assert_eq!(
        SettingsStore::load(&path)
            .settings()
            .files
            .auto_save_delay_ms,
        2500
    );
}

#[test]
fn radio_list_setting_item_selects_enabled_options_and_skips_disabled_option() {
    struct RadioHost {
        selected: Option<usize>,
    }
    let mut rt = Runtime::new(
        RadioHost { selected: Some(0) },
        |state: &RadioHost, cx: &mut Cx<RadioHost>| {
            let theme = WorkbenchTheme::new(cx.env().system_dark);
            setting_item::radio_list_item(
                SettingItemMeta::new("test-radio-list", "Output Mode").stacked(),
                &[
                    setting_item::RadioOption {
                        label: "Mode A".to_owned(),
                        description: None,
                        disabled: false,
                    },
                    setting_item::RadioOption {
                        label: "Mode B".to_owned(),
                        description: None,
                        disabled: true,
                    },
                    setting_item::RadioOption {
                        label: "Mode C".to_owned(),
                        description: None,
                        disabled: false,
                    },
                ],
                state.selected,
                theme,
                |host: &mut RadioHost, idx| host.selected = Some(idx),
            )
        },
        (480.0, 320.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    assert_eq!(live_element(&rt, "test-radio-list").role, "radiogroup");
    rt.click("test-radio-list/items/item1");
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.selected,
        Some(0),
        "disabled radio option must ignore clicks"
    );
    rt.click("test-radio-list/items/item2");
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.selected, Some(2));
}

#[test]
fn accent_palette_and_syntax_studio_styles_preview_save_and_reset() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("settings.toml");
    let session = session_at(&path);
    let mut p = panel("main", &session);

    // Pick non-green Coral accent inside Settings → Appearance and save.
    assert!(p.set_accent(AccentPalette::Coral));
    assert_eq!(
        session.borrow().applied().appearance.accent,
        AccentPalette::Coral
    );
    assert!(p.dirty());
    assert!(p.save());
    assert!(!p.dirty());

    // Edit built-in Strong + H2 styles in SyntaxStudioState and persist via SettingsSession.
    let mut studio = crate::syntax_studio::SyntaxStudioState::new(
        session.borrow().settings(),
        &pica_markdown::CustomSyntaxRuleSet::default(),
    );
    studio.select(crate::syntax_studio::StudioSelection::Builtin(
        crate::style_customizer::SyntaxStyleTarget::Strong,
    ));
    assert!(studio.update_styles(|s| {
        s.strong.color = Some("coral".to_owned());
        s.strong.font_scale = Some(1.05);
    }));
    studio.select(crate::syntax_studio::StudioSelection::Builtin(
        crate::style_customizer::SyntaxStyleTarget::H2,
    ));
    assert!(studio.update_styles(|s| {
        s.h2.border_left = Some(4.0);
        s.h2.margin_top = Some(26.0);
    }));
    assert!(studio.is_dirty());

    let next = studio.draft_global.apply_onto(session.borrow().settings());
    session.borrow_mut().save(next).expect("save global styles");
    studio.mark_active_scope_saved(Some(session.borrow().settings()));
    assert!(!studio.is_dirty());

    let reloaded = SettingsStore::load(&path);
    assert_eq!(reloaded.settings().appearance.accent, AccentPalette::Coral);
    assert_eq!(
        reloaded.settings().styles.strong.color.as_deref(),
        Some("coral")
    );
    assert_eq!(reloaded.settings().styles.h2.border_left, Some(4.0));

    // Reset only H2 leaves Strong intact; Reset all restores empty overrides.
    assert!(studio.reset_selected_builtin_style());
    assert!(studio.draft_global.styles.h2.is_empty());
    assert!(!studio.draft_global.styles.strong.is_empty());
    assert!(studio.reset_all_builtin_styles());
    assert!(studio.draft_global.styles.is_empty());
}

#[test]
fn ai_prompt_templates_crud_saves_immediately_to_settings_toml() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("settings.toml");
    let session = session_at(&path);
    let mut p = panel("main", &session);

    // Starts with the 4 built-in templates and selects the first one (`daily-brief`).
    assert_eq!(p.draft().ai_prompts.templates.len(), 4);
    assert_eq!(p.prompt_form().selected_id.as_deref(), Some("daily-brief"));

    // Create a custom template — persists immediately to settings.toml without clicking global Save.
    assert!(p.create_prompt_template());
    assert_eq!(
        p.prompt_form().selected_id.as_deref(),
        Some("custom-template")
    );
    assert_eq!(
        SettingsStore::load(&path)
            .settings()
            .ai_prompts
            .templates
            .len(),
        5
    );

    // Edit fields and commit immediately.
    {
        let pf = p.prompt_form_mut();
        pf.id.replace_text("release-brief");
        pf.name.replace_text("版本发布简报");
        pf.description.replace_text("发版核心变更与回滚方案");
        pf.output_dir.replace_text("40-发版");
        pf.filename.replace_text("{date}-{slug}.md");
        pf.frontmatter.replace_text("title, date, tags");
        pf.headings.replace_text("核心变更, 验证清单");
        pf.body.replace_text("按模块列出变更与验证结论。");
    }
    assert!(p.apply_selected_prompt_edits());
    assert_eq!(
        p.prompt_form().selected_id.as_deref(),
        Some("release-brief")
    );
    assert!(p.prompt_form().error.is_none());

    let reloaded = SettingsStore::load(&path);
    let saved_tpl = reloaded
        .settings()
        .ai_prompts
        .find("release-brief")
        .expect("saved custom template");
    assert_eq!(saved_tpl.name, "版本发布简报");
    assert_eq!(saved_tpl.output_dir_template, "40-发版");
    assert_eq!(saved_tpl.required_headings, vec!["核心变更", "验证清单"]);

    // Invalid slug surfaces inline error and leaves settings.toml intact.
    p.prompt_form_mut().id.replace_text("INVALID SLUG");
    assert!(!p.apply_selected_prompt_edits());
    assert!(p.prompt_form().error.is_some());
    assert!(
        SettingsStore::load(&path)
            .settings()
            .ai_prompts
            .find("release-brief")
            .is_some()
    );

    // Duplicate and then delete the copy.
    p.select_prompt_template("release-brief");
    assert!(p.duplicate_selected_prompt_template());
    assert_eq!(
        p.prompt_form().selected_id.as_deref(),
        Some("release-brief-copy")
    );
    assert_eq!(
        SettingsStore::load(&path)
            .settings()
            .ai_prompts
            .templates
            .len(),
        6
    );
    assert!(p.delete_selected_prompt_template());
    assert_eq!(
        SettingsStore::load(&path)
            .settings()
            .ai_prompts
            .templates
            .len(),
        5
    );

    // Reset defaults restores the 4 built-in templates immediately.
    assert!(p.reset_default_prompt_templates());
    assert_eq!(
        SettingsStore::load(&path)
            .settings()
            .ai_prompts
            .templates
            .len(),
        4
    );
}

#[test]
fn plugins_section_displays_layer0_packs_layer1_metrics_and_frees_memory_on_disable() {
    let session = session();
    let mut p = panel("main", &session);
    p.set_active_section(SettingsSection::Plugins);

    // Load a Layer 0 declarative pack in memory and invoke both Layer 1 sample plugins.
    let raw_pack = r#"
id = "pack.test-observability"
name = "Test Pack"
version = "1.0.0"
description = "Declarative test pack."
layer = 0
permissions = ["snippets"]

[[snippets]]
trigger = "hi"
title = "Greeting"
body = "Hello Pica"
"#;
    let dir = tempdir().unwrap();
    let path = dir.path().join("pica-pack.toml");
    std::fs::write(&path, raw_pack).unwrap();
    let pack = pica_settings::PackManifest::parse_toml(raw_pack).unwrap();
    p.pack_registry_mut().register_in_memory(
        pack,
        pica_workbench::plugin_packs::PackSource::Workspace,
        path,
        true,
    );

    struct TestFixturePlugin;
    impl pica_workbench::plugin_host::SandboxPlugin for TestFixturePlugin {
        fn manifest(&self) -> pica_workbench::plugin_host::SandboxPluginManifest {
            pica_workbench::plugin_host::SandboxPluginManifest {
                id: "pica.test.fixture-card".to_owned(),
                name: "Fixture Card".to_owned(),
                version: "1.0.0".to_owned(),
                description: "Test-only fixture sandbox plugin".to_owned(),
                layer: 1,
                fenced_languages: vec!["fixture-card".to_owned()],
                panel_title: Some("Fixture Panel".to_owned()),
                permissions: vec!["doc.read".to_owned(), "ui.fenced_block".to_owned()],
                limits: pica_workbench::plugin_host::ExecutionLimits::default(),
            }
        }
        fn handle(
            &self,
            request: &pica_workbench::plugin_host::PluginRequest,
            ctx: &pica_workbench::plugin_host::SandboxContext,
        ) -> Result<
            pica_workbench::plugin_host::PluginResponse,
            pica_workbench::plugin_host::SandboxAbort,
        > {
            ctx.consume_fuel(5)?;
            let title = match request {
                pica_workbench::plugin_host::PluginRequest::RenderFencedBlock { body, .. } => {
                    body.lines().next().unwrap_or("Card").to_owned()
                }
                pica_workbench::plugin_host::PluginRequest::RenderPanel { snapshot } => {
                    snapshot.path.clone()
                }
                pica_workbench::plugin_host::PluginRequest::Action { action, .. } => action.clone(),
            };
            Ok(pica_workbench::plugin_host::PluginResponse {
                ui: Some(pica_workbench::plugin_host::PluginUiNode::Card {
                    title,
                    subtitle: None,
                    badge: Some("OK".to_owned()),
                    tone: pica_workbench::plugin_host::UiTone::Accent,
                    children: vec![pica_workbench::plugin_host::PluginUiNode::Text {
                        content: "Native Rune card.".to_owned(),
                        tone: pica_workbench::plugin_host::UiTone::Default,
                        bold: false,
                    }],
                }),
                proposals: Vec::new(),
                memory_bytes: 512,
            })
        }
    }

    let _ = p.plugin_host_mut().register(TestFixturePlugin, true);
    let card_res = p
        .plugin_host_mut()
        .render_fenced_block("fixture-card", "title: Metrics OK\nNative Rune card.")
        .unwrap()
        .expect("fixture-card output");
    let stats_res = p
        .plugin_host_mut()
        .render_panel(
            "pica.test.fixture-card",
            pica_workbench::plugin_host::DocumentSnapshot::new(
                "note.md",
                pica_buffer::Revision::new(1),
                "# Hello\n\n测试正文内容\n",
            ),
        )
        .unwrap();

    // Render both declarative PluginUiNode outputs natively with Rune (zero WebView).
    let theme = WorkbenchTheme::new(false);
    let _card_el = crate::plugins::render_plugin_ui_node(card_res.ui.as_ref().unwrap(), theme);
    let _stats_el = crate::plugins::render_plugin_ui_node(stats_res.ui.as_ref().unwrap(), theme);

    let mut rt = runtime(p);
    let pack_metrics = element(&rt, "settings-pack-metrics-pack.test-observability");
    assert!(
        pack_metrics
            .text
            .as_deref()
            .is_some_and(|t| t.contains("1.0.0") && t.contains("ms")),
        "expected pack metrics text, got {:?}",
        pack_metrics.text
    );
    let sandbox_metrics = element(&rt, "settings-sandbox-metrics-pica.test.fixture-card");
    assert!(
        sandbox_metrics
            .text
            .as_deref()
            .is_some_and(|t| t.contains("P95") && t.contains("Timeouts 0")),
        "expected sandbox metrics text, got {:?}",
        sandbox_metrics.text
    );

    // One-click disable immediately releases memory for both Layer 0 pack and Layer 1 plugin.
    assert!(
        rt.state
            .panel
            .set_pack_enabled("pack.test-observability", false)
    );
    assert_eq!(rt.state.panel.pack_registry().total_memory_bytes(), 0);
    assert!(
        rt.state
            .panel
            .set_sandbox_plugin_enabled("pica.test.fixture-card", false)
    );
    let disabled_summary = rt
        .state
        .panel
        .sandbox_plugin_summaries()
        .into_iter()
        .find(|s| s.manifest.id == "pica.test.fixture-card")
        .unwrap();
    assert_eq!(disabled_summary.metrics.memory_bytes, 0);
    assert_eq!(
        disabled_summary.metrics.status,
        pica_workbench::plugin_host::PluginRuntimeStatus::Disabled
    );
    rt.state.panel.reload();
    assert!(rt.state.panel.pack_registry().total_memory_bytes() > 0);
    assert_eq!(
        rt.state
            .panel
            .plugin_host_mut()
            .metrics("pica.test.fixture-card")
            .unwrap()
            .status,
        pica_workbench::plugin_host::PluginRuntimeStatus::Enabled
    );
}

#[test]
fn about_section_hosts_export_runtime_and_removes_standalone_export_tab() {
    let _locale = crate::i18n::with_test_locale(crate::i18n::SIMPLIFIED_CHINESE);
    let session = session();
    let mut rt = runtime(panel("main", &session));

    assert!(!has_live_key(&rt, "settings-nav-export"));
    rt.state.panel.set_active_section(SettingsSection::About);
    rt.invalidate();
    settle(&mut rt);

    for key in [
        "settings-about-export-runtime",
        "settings-export-health-status",
        "settings-export-recheck",
    ] {
        assert!(has_live_key(&rt, key), "missing about export key: {key}");
    }

    assert!(matches!(
        rt.state.panel.export_health(),
        crate::settings::ExportHealthState::Unchecked
    ));
    rt.state.panel.ensure_export_health_checked();
    assert!(matches!(
        rt.state.panel.export_health(),
        crate::settings::ExportHealthState::Checking
    ));
}

#[test]
fn files_section_mounts_opt_in_auto_clean_orphan_media_toggle_default_off() {
    let _locale = crate::i18n::with_test_locale(crate::i18n::SIMPLIFIED_CHINESE);
    let session = session();
    let mut rt = runtime(panel("main", &session));

    assert!(!session.borrow().settings().files.auto_clean_orphan_media);
    rt.state.panel.set_active_section(SettingsSection::Files);
    rt.invalidate();
    settle(&mut rt);

    assert!(has_live_key(&rt, "settings-files-auto-clean-orphan-media"));
    rt.state.panel.set_auto_clean_orphan_media(true);
    assert!(rt.state.panel.draft().files.auto_clean_orphan_media);
}

#[test]
fn auto_media_gc_emits_toast_when_acting_and_stays_silent_when_clean() {
    let _locale = crate::i18n::with_test_locale(crate::i18n::ENGLISH);
    let mut toasts = Vec::new();
    crate::workbench_host::push_media_gc_toast(
        crate::usage_stats::MediaGcOutcome {
            notify_user: false,
            result: Ok(pica_workspace::MediaGcReport::default()),
        },
        &mut toasts,
    );
    assert!(toasts.is_empty(), "clean auto-GC must stay silent");

    crate::workbench_host::push_media_gc_toast(
        crate::usage_stats::MediaGcOutcome {
            notify_user: false,
            result: Ok(pica_workspace::MediaGcReport {
                removed_files: 3,
                reclaimed_bytes: 2048,
                ..pica_workspace::MediaGcReport::default()
            }),
        },
        &mut toasts,
    );
    assert_eq!(toasts.len(), 1);
    assert_eq!(
        toasts[0].severity,
        crate::status_chrome::ToastSeverity::Info
    );
    assert!(toasts[0].title.contains("Trash"), "{:?}", toasts[0].title);

    toasts.clear();
    crate::workbench_host::push_media_gc_toast(
        crate::usage_stats::MediaGcOutcome {
            notify_user: false,
            result: Ok(pica_workspace::MediaGcReport {
                removed_files: 1,
                skipped_changed: 2,
                reclaimed_bytes: 512,
                ..pica_workspace::MediaGcReport::default()
            }),
        },
        &mut toasts,
    );
    assert_eq!(toasts.len(), 1);
    assert_eq!(
        toasts[0].severity,
        crate::status_chrome::ToastSeverity::Warning
    );

    toasts.clear();
    crate::workbench_host::push_media_gc_toast(
        crate::usage_stats::MediaGcOutcome {
            notify_user: false,
            result: Err("boom".to_owned()),
        },
        &mut toasts,
    );
    assert_eq!(toasts.len(), 1);
    assert_eq!(
        toasts[0].severity,
        crate::status_chrome::ToastSeverity::Warning
    );
}

#[test]
fn typography_three_column_layout_places_live_preview_center_and_controls_right() {
    let session = session();
    let mut p = panel("main", &session);
    p.set_active_section(SettingsSection::Typography);
    let mut rt = Runtime::new(
        App { panel: p },
        app_view,
        (1280.0, 820.0),
        Env::new(true, 1.0),
    );
    rt.frame(0.0);

    assert!(has_live_key(&rt, "settings-card-typography"));
    assert!(has_live_key(&rt, "settings-typography-preview-pane"));
    assert!(has_live_key(&rt, TYPOGRAPHY_SAMPLE_KEY));
    assert!(has_live_key(&rt, SETTINGS_BODY_KEY));

    let preview_pane = element(&rt, "settings-typography-preview-pane");
    let inspector_body = element(&rt, SETTINGS_BODY_KEY);
    let sample = element(&rt, TYPOGRAPHY_SAMPLE_KEY);
    assert!(
        preview_pane.rect[0] + preview_pane.rect[2] <= inspector_body.rect[0] + 1.0,
        "center preview ({:?}) must sit strictly left of right inspector ({:?})",
        preview_pane.rect,
        inspector_body.rect
    );
    assert!(
        sample.rect[0] >= preview_pane.rect[0]
            && sample.rect[0] + sample.rect[2] <= preview_pane.rect[0] + preview_pane.rect[2] + 1.0,
        "sample ({:?}) must live inside center preview ({:?})",
        sample.rect,
        preview_pane.rect
    );

    rt.click("settings-font-size/stepper/increment");
    settle(&mut rt);
    assert_eq!(
        element(&rt, TYPOGRAPHY_SAMPLE_KEY)
            .text_style
            .map(|s| s.size),
        Some(17.0)
    );

    assert!(rt.state.panel.typography_preview_guides);
    rt.click("settings-typography-guides-toggle");
    settle(&mut rt);
    assert!(!rt.state.panel.typography_preview_guides);
    rt.click("settings-typography-guides-toggle");
    settle(&mut rt);
    assert!(rt.state.panel.typography_preview_guides);

    rt.click("settings-typography-reset");
    settle(&mut rt);
    assert_eq!(
        rt.state.panel.draft().typography,
        TypographySettings::default()
    );
}
