//! End-to-end tests for the independent Syntax Studio (`#448`):
//! - Settings jump links, ordinary Typography preservation, and command/menu/bar entrypoints
//! - Built-in syntax style + custom inline/fold/card/columns `+` preset CRUD
//! - Canonical Visual ↔ File (TOML) round-trip
//! - Explicit Global (`settings.toml`) vs Workspace (`.pica-syntax.toml`) scope isolation
//! - Unsaved-changes guard & no-workspace disabled Workspace scope
//! - Invalid TOML / numeric range / conflict blocking without losing user input
//! - Live / Reading / Raw preview + export degradation parity
//! - Bilingual EN/ZH, keyboard navigation, and wide (1440×900) / narrow (680×760) layout audit

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_markdown::{CustomBlockKind, CustomSyntaxRuleSet, WORKSPACE_SYNTAX_FILE};
use pica_settings::{
    BlockExportStrategySetting, InlineExportStrategySetting, Language, Settings, SettingsStore,
    StylePresetId, ThemeSetting,
};
use rune::{Key, KeyEvent, TextEdit};
use tempfile::TempDir;

use super::{
    CustomBlockPreset, GlobalSyntaxFileDoc, PendingStudioGuard, RuleProvenance,
    STUDIO_ADD_CARD_KEY, STUDIO_ADD_COLUMNS_KEY, STUDIO_ADD_FOLD_KEY, STUDIO_ADD_INLINE_KEY,
    STUDIO_CLOSE_KEY, STUDIO_GUARD_CANCEL_KEY, STUDIO_GUARD_DISCARD_KEY, STUDIO_GUARD_KEY,
    STUDIO_GUARD_SAVE_KEY, STUDIO_INSPECTOR_COL_KEY, STUDIO_LIBRARY_COL_KEY,
    STUDIO_NARROW_TABS_KEY, STUDIO_OPEN_CONFIG_KEY, STUDIO_PREVIEW_COL_KEY, STUDIO_ROOT_KEY,
    STUDIO_SAVE_KEY, STUDIO_SCOPE_KEY, STUDIO_SINGLE_PREVIEW_KEY, STUDIO_WORKSPACE_DISABLED_KEY,
    StudioHostAction, StudioLaunchTarget, StudioNarrowTab, StudioScope, StudioSelection,
    SyntaxStudioState,
};
use crate::commands::CommandEffect;
use crate::layout_audit::audit_runtime;
use crate::menus::MenuCommand;
use crate::settings_sections::SettingsSection;
use crate::state::{MAIN_WINDOW_KEY, WorkbenchState};
use crate::style_customizer::{StyleColorSlot, SyntaxStyleTarget};
use crate::test_support::{TestRuntime, TestWorkbench, has_live_key, live_element};
use crate::workbench_chrome::ACTIVITY_STYLE_STUDIO_KEY;
use crate::workbench_host::{
    ActiveSurface, dispatch_command_effect, dispatch_menu_command, dispatch_studio_action,
    open_export_for_document, open_syntax_studio,
};

const SAMPLE_NOTE: &str = "\
# Syntax Studio Demo

Body with @@重点标记@@, **bold**, and `@@code@@`.

:::fold Details
Folded body with @@nested@@.
:::

:::card Summary
Card body text.
:::
";

fn boot_studio_workbench(
    settings_path: Option<std::path::PathBuf>,
    size: (f32, f32),
    dark: bool,
) -> TestRuntime {
    let mut wb = TestWorkbench::new()
        .unwatched()
        .with_file("demo.md", SAMPLE_NOTE)
        .open_markdown("demo.md")
        .live();
    if let Some(path) = settings_path {
        wb = wb.with_settings_path(path);
    }
    wb.boot_strict(size, dark)
}

#[test]
fn open_from_settings_command_menu_and_activity_bar_replaces_old_inline_editors() {
    let _locale = crate::i18n::lock_global_locale_for_test();
    let mut rt = boot_studio_workbench(None, (1440.0, 900.0), false);

    // 1. Settings → Typography keeps ordinary Typography controls and links to Syntax Studio.
    rt.with_tx(|s, tx| {
        dispatch_command_effect(s, MAIN_WINDOW_KEY, CommandEffect::Settings, tx);
        let p = &mut s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().settings_panel;
        p.set_active_section(SettingsSection::Typography);
    });
    rt.settle();
    assert!(rt.has_key("settings-font-size/value/input"));
    assert!(rt.has_key("settings-line-height/value/input"));
    assert!(rt.has_key("settings-max-line-width/value/input"));
    assert!(rt.has_key("settings-font-families"));
    assert!(rt.has_key("settings-open-syntax-studio-from-typography"));
    assert!(!rt.has_key("settings-style-preset-technical"));

    // Jump from Typography opens Syntax Studio focused on built-in styles.
    for _ in 0..16 {
        let body = rt.element_rect("settings-body");
        let el = rt.element_rect("settings-open-syntax-studio-from-typography");
        if el[1] >= body[1] + 8.0 && el[1] + el[3] <= body[1] + body[3] - 8.0 {
            break;
        }
        let delta = if el[1] + el[3] > body[1] + body[3] - 8.0 {
            -220.0
        } else {
            220.0
        };
        rt.wheel(body[0] + body[2] * 0.5, body[1] + body[3] * 0.5, delta);
        rt.step();
    }
    rt.click_frame("settings-open-syntax-studio-from-typography");
    rt.settle();
    assert!(rt.main_win().syntax_studio.is_open());
    assert!(!rt.main_win().settings_panel.is_open());
    assert_eq!(
        rt.main_win().sub.active_surface,
        ActiveSurface::SyntaxStudio
    );
    assert!(rt.has_key(STUDIO_ROOT_KEY));

    // 2. Settings → Custom Syntax replaces old cramped CRUD editor with jump links.
    rt.with_tx(|s, tx| {
        dispatch_command_effect(s, MAIN_WINDOW_KEY, CommandEffect::Settings, tx);
        let p = &mut s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().settings_panel;
        p.set_active_section(SettingsSection::CustomSyntax);
    });
    rt.settle();
    assert!(rt.has_key("settings-open-syntax-studio"));
    assert!(rt.has_key("settings-open-syntax-studio-workspace"));
    assert!(!rt.has_key("settings-custom-syntax-add-inline"));

    // Jump into Workspace scope directly from Settings → Custom Syntax.
    rt.click_frame("settings-open-syntax-studio-workspace");
    rt.settle();
    assert!(rt.main_win().syntax_studio.is_open());
    assert_eq!(rt.main_win().syntax_studio.scope, StudioScope::Workspace);

    // 3. Close via header button, reopen via Command Palette & Menu & Activity Bar.
    rt.click_frame(STUDIO_CLOSE_KEY);
    rt.settle();
    assert!(!rt.main_win().syntax_studio.is_open());

    rt.with_tx(|s, tx| {
        dispatch_command_effect(s, MAIN_WINDOW_KEY, CommandEffect::OpenSyntaxStudio, tx);
    });
    rt.settle();
    assert!(rt.main_win().syntax_studio.is_open());

    assert!(!rt.has_key(ACTIVITY_STYLE_STUDIO_KEY));
    rt.click_frame(STUDIO_CLOSE_KEY);
    rt.settle();
    if !rt.has_key(ACTIVITY_STYLE_STUDIO_KEY) {
        rt.click_settle(crate::window::TITLEBAR_SIDEBAR_KEY);
    }
    rt.click_frame(ACTIVITY_STYLE_STUDIO_KEY);
    rt.settle();
    assert!(rt.main_win().syntax_studio.is_open());
    rt.click_frame(STUDIO_CLOSE_KEY);
    rt.settle();
    assert!(!rt.main_win().syntax_studio.is_open());

    rt.with_tx(|s, tx| {
        dispatch_menu_command(s, MAIN_WINDOW_KEY, MenuCommand::OpenSyntaxStudio, tx);
    });
    rt.settle();
    assert!(rt.main_win().syntax_studio.is_open());
}

#[test]
fn studio_palette_tracks_one_slot_and_preview_switches_do_not_change_the_draft() {
    let _locale = crate::i18n::lock_global_locale_for_test();
    let mut rt = boot_studio_workbench(None, (1340., 820.), true);
    rt.with_tx(|s, tx| {
        dispatch_command_effect(s, MAIN_WINDOW_KEY, CommandEffect::OpenSyntaxStudio, tx)
    });
    rt.settle();
    assert!(rt.has_key("studio-note-scroll"));
    assert!(rt.has_key("studio-fg-coral"));
    assert!(!rt.has_key("studio-bg-coral"));
    assert!(!rt.has_key("studio-block-mt"));
    rt.click_frame("studio-spacing");
    assert!(rt.has_key("studio-block-mt"));
    assert!(rt.has_key("studio-block-scale-slider"));
    rt.click_frame("studio-bg-select");
    assert!(rt.has_key("studio-bg-coral"));
    assert!(!rt.has_key("studio-fg-coral"));
    rt.click_frame("studio-bg-coral");
    let edited = rt.main_win().syntax_studio.draft_global.clone();
    assert_eq!(edited.styles.h1.background.as_deref(), Some("coral"));
    rt.click_frame("studio-compare");
    let st = &rt.main_win().syntax_studio;
    assert_eq!(st.preview_styles(), &st.baseline_global.styles);
    let dark = crate::settings_host::theme_for_settings(
        &rt.main_win().settings_panel.applied_settings(),
        rt.main_win().last_system_dark.get(),
    )
    .dark;
    rt.click_frame("studio-paper");
    rt.click_frame("studio-compare");
    let st = &rt.main_win().syntax_studio;
    assert_eq!(st.preview_dark, Some(!dark));
    assert_eq!(st.preview_styles(), &edited.styles);
    assert_eq!(st.draft_global, edited);
    assert!(st.is_dirty());
    rt.click_frame("studio-bg-default");
    assert_eq!(
        rt.main_win()
            .syntax_studio
            .draft_global
            .styles
            .h1
            .background,
        None
    );
}

#[test]
fn builtin_selection_custom_preset_crud_and_visual_file_roundtrip() {
    let mut studio = SyntaxStudioState::default();
    studio.open_with(
        &Settings::default(),
        &CustomSyntaxRuleSet::default(),
        true,
        StudioLaunchTarget::Default,
    );

    // Built-in selection + style preset + field edits.
    assert!(studio.apply_style_preset(StylePresetId::Academic));
    studio.select(StudioSelection::Builtin(SyntaxStyleTarget::H1));
    assert!(studio.set_selected_color(
        StyleColorSlot::Foreground,
        false,
        Some("#2563EB".to_owned())
    ));
    assert!(studio.update_styles(|s| {
        s.h1.font_scale = Some(2.15);
        s.h1.border_bottom = Some(2.0);
    }));

    // Custom inline + fold + card + columns preset CRUD.
    studio.add_custom_inline_preset();
    assert!(studio.mutate_selected_inline(|r| {
        r.name = "Key Concept".to_owned();
        r.icon_prefix = Some("◆ ".to_owned());
        r.bold = Some(true);
        r.italic = Some(true);
        r.font_scale = Some(1.1);
        r.border_radius = Some(6.0);
        r.export = InlineExportStrategySetting::Brackets;
    }));
    studio.add_custom_block_preset(CustomBlockPreset::Fold);
    studio.add_custom_block_preset(CustomBlockPreset::Card);
    studio.add_custom_block_preset(CustomBlockPreset::Columns);
    assert!(studio.mutate_selected_block(|r| {
        r.kind = CustomBlockKind::Fenced;
        r.max_width = Some(640.0);
        r.columns = Some(3);
        r.top_bar = Some(true);
        r.export = BlockExportStrategySetting::TitledSection;
    }));
    assert_eq!(studio.draft_global.custom_syntax.inline.len(), 1);
    assert_eq!(studio.draft_global.custom_syntax.block.len(), 3);

    // Duplicate + toggle + delete.
    assert!(studio.duplicate_selected_custom_rule());
    assert_eq!(studio.draft_global.custom_syntax.block.len(), 4);
    let dup_id = studio.draft_global.custom_syntax.block[3].id.clone();
    assert!(studio.toggle_custom_rule_by_id(false, &dup_id));
    assert!(!studio.draft_global.custom_syntax.block[3].enabled);
    assert!(studio.delete_custom_rule_by_id(false, &dup_id));
    assert_eq!(studio.draft_global.custom_syntax.block.len(), 3);

    // GlobalSyntaxFileDoc::apply_onto patches ONLY syntax/style/accent onto Settings.
    let expected = studio.draft_global.clone();
    let mut base = Settings::default();
    base.typography.font_size = 19.0;
    base.files.auto_save_delay_ms = 2500;
    let patched = expected.apply_onto(&base);
    assert_eq!(patched.typography.font_size, 19.0);
    assert_eq!(patched.files.auto_save_delay_ms, 2500);
    assert_eq!(patched.styles.h1.font_scale, Some(2.15));
    assert_eq!(patched.styles.h1.border_bottom, Some(2.0));
    assert_eq!(GlobalSyntaxFileDoc::from_settings(&patched), expected);
}

#[test]
fn global_vs_workspace_scope_isolation_preserves_unrelated_settings_and_never_cross_writes() {
    let _locale = crate::i18n::with_test_locale(crate::i18n::ENGLISH);
    let cfg_dir = TempDir::new().unwrap();
    let settings_path = cfg_dir.path().join("settings.toml");

    // Seed global settings.toml with non-syntax user preferences that MUST stay untouched.
    let mut initial = Settings::default();
    initial.general.language = Language::SimplifiedChinese;
    initial.appearance.theme = ThemeSetting::Dark;
    initial.typography.font_size = 19.0;
    initial.typography.max_line_width = 760.0;
    initial.files.auto_save_delay_ms = 2500;
    {
        let mut store = SettingsStore::load(&settings_path);
        store.save(initial).expect("seed settings.toml");
    }

    let mut rt = boot_studio_workbench(Some(settings_path.clone()), (1440.0, 900.0), true);
    let ws_syntax_path = rt.state.workspace.root().join(WORKSPACE_SYNTAX_FILE);
    assert!(!ws_syntax_path.exists());

    // 1. Open Syntax Studio in Global scope, add a global inline rule + H2 style, and Save.
    rt.with_tx(|s, tx| {
        open_syntax_studio(s, MAIN_WINDOW_KEY, StudioLaunchTarget::Default, Some(tx));
        let st = &mut s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().syntax_studio;
        st.add_custom_inline_preset();
        st.update_styles(|styles| {
            styles.h2.color = Some("#4A9EFF".to_owned());
            styles.h2.border_left = Some(3.0);
        });
        dispatch_studio_action(s, MAIN_WINDOW_KEY, StudioHostAction::Save, Some(tx));
    });
    rt.settle();

    // Global settings.toml saved syntax/styles AND preserved every unrelated field.
    let reloaded_global = SettingsStore::load(&settings_path).settings().clone();
    assert_eq!(
        reloaded_global.general.language,
        Language::SimplifiedChinese
    );
    assert_eq!(reloaded_global.appearance.theme, ThemeSetting::Dark);
    assert_eq!(reloaded_global.typography.font_size, 19.0);
    assert_eq!(reloaded_global.typography.max_line_width, 760.0);
    assert_eq!(reloaded_global.files.auto_save_delay_ms, 2500);
    assert_eq!(reloaded_global.styles.h2.color.as_deref(), Some("#4A9EFF"));
    assert_eq!(reloaded_global.custom_syntax.inline.len(), 1);
    // Global Save MUST NOT touch workspace `.pica-syntax.toml`.
    assert!(!ws_syntax_path.exists());

    // 2. Switch to Workspace scope: Global rule shows Global provenance and cannot edit
    //    until explicitly overridden; add a Workspace-only card rule and override inline rule.
    rt.with_tx(|s, tx| {
        let st = &mut s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().syntax_studio;
        assert!(st.request_scope_switch(StudioScope::Workspace, true));
        let entries = st.merged_inline_entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].provenance, RuleProvenance::Global);
        st.select(StudioSelection::CustomInline {
            id: "focus-tag".to_owned(),
            fallback_idx: 0,
        });
        // Built-in styles are read-only in Workspace scope.
        assert!(!st.update_styles(|styles| styles.h1.font_scale = Some(2.4)));
        // Explicitly override global inline rule in workspace.
        assert!(st.override_selected_in_workspace(true));
        assert!(st.mutate_selected_inline(|r| r.name = "Workspace Tag".to_owned()));
        // Also add a Workspace-only block rule.
        st.add_custom_block_preset(CustomBlockPreset::Card);
        let entries_after = st.merged_inline_entries();
        assert_eq!(
            entries_after[0].provenance,
            RuleProvenance::WorkspaceOverride
        );
        let block_entries = st.merged_block_entries();
        assert_eq!(block_entries[0].provenance, RuleProvenance::Workspace);
        dispatch_studio_action(s, MAIN_WINDOW_KEY, StudioHostAction::Save, Some(tx));
    });
    rt.settle();

    // Workspace `.pica-syntax.toml` now exists and holds ONLY workspace rules.
    let raw_ws = std::fs::read_to_string(&ws_syntax_path).expect(".pica-syntax.toml written");
    let parsed_ws = CustomSyntaxRuleSet::from_toml(&raw_ws).expect("valid workspace toml");
    assert_eq!(parsed_ws.inline.len(), 1);
    assert_eq!(parsed_ws.inline[0].name, "Workspace Tag");
    assert_eq!(parsed_ws.block.len(), 1);
    assert_eq!(parsed_ws.block[0].fence_type, "card");

    // Global `settings.toml` was NOT overwritten by Workspace Save!
    let reloaded_global_after = SettingsStore::load(&settings_path).settings().clone();
    assert_eq!(
        reloaded_global_after.custom_syntax.inline[0].name,
        "重点标记"
    );
    assert!(reloaded_global_after.custom_syntax.block.is_empty());
}

#[test]
fn no_workspace_disables_workspace_scope_and_dirty_guard_prevents_silent_discard() {
    let _locale = crate::i18n::lock_global_locale_for_test();

    // 1. No-workspace Launcher mode: Workspace scope is visibly disabled with explicit reason.
    let welcome = WorkbenchState::open_welcome_for_tests().unwrap();
    let mut rt_welcome = TestRuntime::from_state_strict(welcome, (1280.0, 820.0), false);
    rt_welcome.with_tx(|s, tx| {
        dispatch_command_effect(s, MAIN_WINDOW_KEY, CommandEffect::OpenSyntaxStudio, tx);
    });
    rt_welcome.settle();
    assert!(rt_welcome.main_win().syntax_studio.is_open());
    assert_eq!(
        rt_welcome.main_win().syntax_studio.scope,
        StudioScope::Global
    );
    assert!(rt_welcome.has_key(STUDIO_WORKSPACE_DISABLED_KEY));
    rt_welcome.with_tx(|s, _| {
        let st = &mut s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().syntax_studio;
        assert!(!st.request_scope_switch(StudioScope::Workspace, false));
        assert_eq!(st.scope, StudioScope::Global);
    });
    audit_runtime(&rt_welcome).assert_clean("syntax-studio-no-workspace-disabled-scope");

    // 2. Dirty scope-switch guard and close guard never silently discard or mix scopes.
    let cfg_dir = TempDir::new().unwrap();
    let settings_path = cfg_dir.path().join("settings.toml");
    let mut rt = boot_studio_workbench(Some(settings_path), (1440.0, 900.0), false);
    rt.with_tx(|s, tx| {
        open_syntax_studio(s, MAIN_WINDOW_KEY, StudioLaunchTarget::Default, Some(tx));
        let st = &mut s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().syntax_studio;
        st.add_custom_inline_preset();
        assert!(st.is_dirty());
        // Attempting to switch scope arms the guard without discarding.
        assert!(!st.request_scope_switch(StudioScope::Workspace, true));
        assert_eq!(
            st.pending_guard,
            Some(PendingStudioGuard::SwitchScope(StudioScope::Workspace))
        );
        assert_eq!(st.scope, StudioScope::Global);
    });
    rt.settle();
    assert!(rt.has_key(STUDIO_GUARD_KEY));
    audit_runtime(&rt).assert_clean("syntax-studio-dirty-scope-guard");

    // Clicking "Stay" clears the guard and keeps dirty Global draft intact.
    rt.click_frame(STUDIO_GUARD_CANCEL_KEY);
    rt.settle();
    assert_eq!(rt.main_win().syntax_studio.pending_guard, None);
    assert!(rt.main_win().syntax_studio.is_dirty());
    assert_eq!(rt.main_win().syntax_studio.scope, StudioScope::Global);

    // Arm guard again and choose "Discard & Continue" -> discards Global edit & switches to Workspace.
    rt.with_tx(|s, _| {
        let st = &mut s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().syntax_studio;
        assert!(!st.request_scope_switch(StudioScope::Workspace, true));
    });
    rt.settle();
    rt.click_frame(STUDIO_GUARD_DISCARD_KEY);
    rt.settle();
    assert_eq!(rt.main_win().syntax_studio.scope, StudioScope::Workspace);
    assert!(!rt.main_win().syntax_studio.is_dirty());
    assert!(
        rt.main_win()
            .syntax_studio
            .draft_global
            .custom_syntax
            .is_empty()
    );

    // Edit Workspace scope, arm guard on SwitchScope(Global), and choose "Save & Continue".
    rt.with_tx(|s, _| {
        let st = &mut s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().syntax_studio;
        st.add_custom_block_preset(CustomBlockPreset::Fold);
        assert!(!st.request_scope_switch(StudioScope::Global, true));
    });
    rt.settle();
    rt.click_frame(STUDIO_GUARD_SAVE_KEY);
    rt.settle();
    assert_eq!(rt.main_win().syntax_studio.scope, StudioScope::Global);
    assert!(!rt.main_win().syntax_studio.is_dirty());
    assert!(
        rt.state
            .workspace
            .root()
            .join(WORKSPACE_SYNTAX_FILE)
            .exists()
    );

    // Dirty Escape / Close arms CloseStudio guard instead of silently closing.
    rt.with_tx(|s, _| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .syntax_studio
            .add_custom_inline_preset();
    });
    rt.settle();
    rt.click_frame(STUDIO_CLOSE_KEY);
    rt.settle();
    assert!(rt.main_win().syntax_studio.is_open());
    assert_eq!(
        rt.main_win().syntax_studio.pending_guard,
        Some(PendingStudioGuard::CloseStudio)
    );
}

#[test]
fn invalid_toml_numeric_range_and_conflict_block_save_and_preserve_raw_text() {
    let _locale = crate::i18n::lock_global_locale_for_test();
    let cfg_dir = TempDir::new().unwrap();
    let settings_path = cfg_dir.path().join("settings.toml");
    let mut rt = boot_studio_workbench(Some(settings_path.clone()), (1440.0, 900.0), true);
    let ws_syntax_path = rt.state.workspace.root().join(WORKSPACE_SYNTAX_FILE);
    let doc_count_before = rt.state.workspace.open_documents().count();

    rt.with_tx(|s, tx| {
        open_syntax_studio(s, MAIN_WINDOW_KEY, StudioLaunchTarget::Default, Some(tx));
    });
    rt.settle();
    assert!(rt.has_key(STUDIO_OPEN_CONFIG_KEY));
    assert_eq!(
        rt.state.workspace.open_documents().count(),
        doc_count_before
    );

    // 1. Invalid HEX blocks Save, preserves raw input, and writes nothing to disk.
    rt.with_tx(|s, tx| {
        let st = &mut s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().syntax_studio;
        st.form.hex_fg = TextEdit::new("not-a-hex");
        assert!(!st.apply_color_input(StyleColorSlot::Foreground, false));
        assert_eq!(st.form.hex_fg.text, "not-a-hex");
        assert!(st.form.hex_error.is_some());
        dispatch_studio_action(s, MAIN_WINDOW_KEY, StudioHostAction::Save, Some(tx));
    });
    rt.settle();
    assert_eq!(
        rt.main_win().sub.toasts.latest().map(|t| t.severity),
        Some(crate::status_chrome::ToastSeverity::Error)
    );
    assert!(!rt.has_key("syntax-studio-status"));
    assert!(!settings_path.exists());
    audit_runtime(&rt).assert_clean("syntax-studio-invalid-hex-error");

    // 2. Out-of-range numeric value blocks Save and writes nothing to disk.
    rt.with_tx(|s, tx| {
        let st = &mut s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().syntax_studio;
        st.discard_active_scope();
        st.update_styles(|styles| styles.h1.font_scale = Some(9.5));
        dispatch_studio_action(s, MAIN_WINDOW_KEY, StudioHostAction::Save, Some(tx));
    });
    rt.settle();
    assert_eq!(
        rt.main_win().sub.toasts.latest().map(|t| t.severity),
        Some(crate::status_chrome::ToastSeverity::Error)
    );
    assert!(!settings_path.exists());

    // 3. Built-in Markdown delimiter conflict (`$$...$$`) blocks Save and shows conflict alert.
    rt.with_tx(|s, tx| {
        let st = &mut s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().syntax_studio;
        st.discard_active_scope();
        st.add_custom_inline_preset();
        st.form.inline_start = TextEdit::new("$$");
        st.form.inline_end = TextEdit::new("$$");
        assert!(st.apply_custom_text_fields());
        dispatch_studio_action(s, MAIN_WINDOW_KEY, StudioHostAction::Save, Some(tx));
    });
    rt.settle();
    assert_eq!(
        rt.main_win().sub.toasts.latest().map(|t| t.severity),
        Some(crate::status_chrome::ToastSeverity::Error)
    );
    assert!(!settings_path.exists());
    audit_runtime(&rt).assert_clean("syntax-studio-conflict-error");

    // 4. Open Config File materializes `settings.toml` (Global) and `.pica-syntax.toml` (Workspace).
    rt.with_tx(|s, tx| {
        let st = &mut s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().syntax_studio;
        st.discard_active_scope();
        dispatch_studio_action(
            s,
            MAIN_WINDOW_KEY,
            StudioHostAction::OpenConfigFile,
            Some(tx),
        );
    });
    rt.settle();
    assert!(settings_path.exists());
    assert!(!rt.has_key("syntax-studio-status"));
    assert_eq!(
        rt.main_win().sub.toasts.latest().map(|t| t.severity),
        Some(crate::status_chrome::ToastSeverity::Info)
    );

    rt.with_tx(|s, tx| {
        let st = &mut s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().syntax_studio;
        assert!(st.request_scope_switch(StudioScope::Workspace, true));
        dispatch_studio_action(
            s,
            MAIN_WINDOW_KEY,
            StudioHostAction::OpenConfigFile,
            Some(tx),
        );
    });
    rt.settle();
    assert!(ws_syntax_path.exists());
    assert_eq!(
        rt.main_win().sub.toasts.latest().map(|t| t.severity),
        Some(crate::status_chrome::ToastSeverity::Info)
    );
}

#[test]
fn save_updates_live_reading_raw_previews_and_export_degradation_parity() {
    let _locale = crate::i18n::lock_global_locale_for_test();
    let cfg_dir = TempDir::new().unwrap();
    let settings_path = cfg_dir.path().join("settings.toml");
    let mut rt = boot_studio_workbench(Some(settings_path), (1440.0, 900.0), false);

    // Save a Global inline rule + Workspace fold rule through Syntax Studio.
    rt.with_tx(|s, tx| {
        open_syntax_studio(s, MAIN_WINDOW_KEY, StudioLaunchTarget::Default, Some(tx));
        let st = &mut s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().syntax_studio;
        st.add_custom_inline_preset();
        st.update_styles(|styles| styles.h1.color = Some("#B45309".to_owned()));
        dispatch_studio_action(s, MAIN_WINDOW_KEY, StudioHostAction::Save, Some(tx));

        let st = &mut s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().syntax_studio;
        assert!(st.request_scope_switch(StudioScope::Workspace, true));
        st.add_custom_block_preset(CustomBlockPreset::Fold);
        dispatch_studio_action(s, MAIN_WINDOW_KEY, StudioHostAction::Save, Some(tx));
        dispatch_studio_action(s, MAIN_WINDOW_KEY, StudioHostAction::Close, Some(tx));
    });
    rt.settle();
    assert!(!rt.main_win().syntax_studio.is_open());

    // Live, Reading, and Raw Source all render cleanly with the saved rules & styles.
    for key in ["projection-live", "projection-reading", "projection-raw"] {
        rt.click_frame("projection-control");
        rt.click_frame(key);
        rt.settle();
        audit_runtime(&rt).assert_clean(&format!("after-studio-save-{key}"));
    }

    // ExportTarget receives global custom syntax so export merges Global + Workspace cleanly.
    let doc_id = rt.main_win().pane.tabs().active().expect("active doc");
    rt.with_tx(|s, _| {
        open_export_for_document(s, MAIN_WINDOW_KEY, doc_id);
    });
    let merged_for_export = crate::custom_syntax::effective_custom_syntax(
        &rt.main_win()
            .settings_panel
            .applied_settings()
            .custom_syntax,
        &rt.main_win().sub.workspace_custom_syntax,
    );
    assert_eq!(merged_for_export.inline.len(), 1);
    // Workspace `fold` overrides the built-in `fold` rule while keeping built-in `proof`.
    assert_eq!(merged_for_export.block.len(), 2);
    assert!(
        merged_for_export
            .block
            .iter()
            .any(|r| r.fence_type == "fold")
    );
    assert!(
        merged_for_export
            .block
            .iter()
            .any(|r| r.fence_type == "proof")
    );
    let sample_export_src = "Text @@重点标记@@\n\n:::fold Details\nBody\n:::";
    let export_rope = pica_buffer::Rope::from(sample_export_src);
    let export_tree =
        pica_markdown::SyntaxTree::parse(&export_rope, pica_markdown::DialectFlags::pica());
    let degraded = pica_markdown::degrade_markdown_for_export(
        &export_tree,
        &export_rope,
        &merged_for_export,
        pica_markdown::ExportDegradeTarget::Markdown,
    );
    assert!(degraded.contains("**★ 重点标记**"));
    assert!(!degraded.contains(":::fold"));
}

#[test]
fn bilingual_wide_1440_narrow_680_responsive_tabs_and_keyboard_audit() {
    let locales = [
        (
            "en",
            Language::English,
            crate::i18n::ENGLISH,
            "Syntax Studio",
            false,
        ),
        (
            "zh",
            Language::SimplifiedChinese,
            crate::i18n::SIMPLIFIED_CHINESE,
            "语法工作台",
            true,
        ),
    ];

    // 1. Wide 1440×900 in EN & ZH-CN (Dark & Light, Visual & File modes).
    for (tag, lang, locale_tag, title, dark) in locales {
        let _locale = crate::i18n::with_test_locale(locale_tag);
        let mut rt = TestWorkbench::new()
            .unwatched()
            .with_file("demo.md", SAMPLE_NOTE)
            .open_markdown("demo.md")
            .with_settings(move |s| s.general.language = lang)
            .live()
            .boot_strict((1440.0, 900.0), dark);

        rt.with_tx(|s, tx| {
            open_syntax_studio(s, MAIN_WINDOW_KEY, StudioLaunchTarget::Default, Some(tx));
        });
        rt.settle();
        assert!(
            rt.elements()
                .iter()
                .any(|el| el.text.as_deref() == Some(title))
        );

        // Wide layout mounts all 3 columns side-by-side (`x_library < x_preview < x_inspector`).
        assert!(has_live_key(&rt, STUDIO_PREVIEW_COL_KEY));
        assert!(has_live_key(&rt, STUDIO_LIBRARY_COL_KEY));
        assert!(has_live_key(&rt, STUDIO_INSPECTOR_COL_KEY));
        assert!(!has_live_key(&rt, STUDIO_NARROW_TABS_KEY));
        let r_prev = live_element(&rt, STUDIO_PREVIEW_COL_KEY).rect;
        let r_lib = live_element(&rt, STUDIO_LIBRARY_COL_KEY).rect;
        let r_insp = live_element(&rt, STUDIO_INSPECTOR_COL_KEY).rect;
        assert!(r_lib[0] + r_lib[2] <= r_prev[0] + 1.0);
        assert!(r_prev[0] + r_prev[2] <= r_insp[0] + 1.0);
        assert!(has_live_key(&rt, STUDIO_OPEN_CONFIG_KEY));
        assert!(has_live_key(&rt, "studio-block-typography"));
        assert!(has_live_key(&rt, "studio-block-container"));
        audit_runtime(&rt).assert_clean(&format!("{tag}-wide-visual-builtin"));

        // Add inline & block presets via `+` buttons and audit both modular inspectors.
        rt.click_frame("studio-library-1");
        rt.settle();
        rt.click_frame(STUDIO_ADD_INLINE_KEY);
        rt.settle();
        assert!(has_live_key(&rt, "studio-block-trigger"));
        assert!(has_live_key(&rt, "studio-block-typography"));
        assert!(has_live_key(&rt, "studio-block-container"));
        audit_runtime(&rt).assert_clean(&format!("{tag}-wide-visual-custom-inline"));

        rt.click_frame(STUDIO_ADD_FOLD_KEY);
        rt.click_frame(STUDIO_ADD_CARD_KEY);
        rt.click_frame(STUDIO_ADD_COLUMNS_KEY);
        rt.settle();
        assert!(has_live_key(&rt, "studio-block-trigger"));
        assert!(has_live_key(&rt, "studio-block-container"));
        assert!(has_live_key(&rt, "studio-block-interaction"));
        audit_runtime(&rt).assert_clean(&format!("{tag}-wide-visual-custom-block"));
    }

    // 2. Narrow 680×760 responsive layout in EN & ZH-CN: switches cleanly across
    //    Preview / Library / Inspector tabs while preserving selection, draft & scope!
    for (tag, lang, locale_tag, title, dark) in locales {
        let _locale = crate::i18n::with_test_locale(locale_tag);
        let mut rt = TestWorkbench::new()
            .unwatched()
            .with_file("demo.md", SAMPLE_NOTE)
            .open_markdown("demo.md")
            .with_settings(move |s| s.general.language = lang)
            .live()
            .boot_strict((680.0, 760.0), dark);

        rt.with_tx(|s, tx| {
            open_syntax_studio(s, MAIN_WINDOW_KEY, StudioLaunchTarget::Default, Some(tx));
            s.windows
                .get_mut(MAIN_WINDOW_KEY)
                .unwrap()
                .syntax_studio
                .add_custom_inline_preset();
        });
        rt.settle();
        assert!(
            rt.elements()
                .iter()
                .any(|el| el.text.as_deref() == Some(title))
        );
        assert!(has_live_key(&rt, STUDIO_NARROW_TABS_KEY));

        for tab in [
            StudioNarrowTab::Preview,
            StudioNarrowTab::Library,
            StudioNarrowTab::Inspector,
        ] {
            rt.with_tx(|s, _| {
                s.windows
                    .get_mut(MAIN_WINDOW_KEY)
                    .unwrap()
                    .syntax_studio
                    .narrow_tab = tab;
            });
            rt.settle();
            audit_runtime(&rt).assert_clean(&format!("{tag}-narrow-{tab:?}"));
        }
        // Draft & selection remained intact across all narrow tab switches.
        assert!(rt.main_win().syntax_studio.is_dirty());
        assert!(matches!(
            rt.main_win().syntax_studio.selection,
            StudioSelection::CustomInline { .. }
        ));

        // Keyboard focus reachability & Escape dirty-guard check.
        assert!(has_live_key(&rt, STUDIO_SCOPE_KEY));
        assert!(has_live_key(&rt, STUDIO_OPEN_CONFIG_KEY));
        assert!(has_live_key(&rt, STUDIO_SAVE_KEY));
        rt.press(KeyEvent::from(Key::Tab));
        rt.press(KeyEvent::from(Key::Escape));
        rt.settle();
        assert_eq!(
            rt.main_win().syntax_studio.pending_guard,
            Some(PendingStudioGuard::CloseStudio)
        );
    }
}

#[test]
fn builtin_custom_block_preview_renders_cards_cleanly_without_false_workspace_error() {
    let _locale = crate::i18n::with_test_locale(crate::i18n::SIMPLIFIED_CHINESE);
    let mut rt = TestWorkbench::new()
        .unwatched()
        .with_file("demo.md", SAMPLE_NOTE)
        .open_markdown("demo.md")
        .with_settings(|s| s.general.language = Language::SimplifiedChinese)
        .live()
        .boot_strict((1440.0, 900.0), true);

    rt.with_tx(|s, tx| {
        open_syntax_studio(s, MAIN_WINDOW_KEY, StudioLaunchTarget::Default, Some(tx));
        let st = &mut s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().syntax_studio;
        st.preview_source = super::StudioPreviewSource::Showcase;
        st.select(StudioSelection::CustomBlock {
            id: "builtin-fold".to_owned(),
            fallback_idx: 0,
        });
    });
    rt.settle();

    // 1. Clean 1:1 single-element preview renders ONLY the selected built-in block (`:::fold`).
    assert!(has_live_key(&rt, STUDIO_SINGLE_PREVIEW_KEY));
    assert!(has_live_key(&rt, "syntax-studio-custom-block-0"));
    assert!(!has_live_key(&rt, "syntax-studio-custom-block-1"));
    assert!(!has_live_key(&rt, "syntax-studio-sample-input"));

    // 2. Zero mixed showcase prose, zero debug timing stats, zero false workspace error.
    for el in rt.elements() {
        if el.exiting || el.role == "textbox" {
            continue;
        }
        if let Some(txt) = el.text.as_deref() {
            assert!(
                !txt.contains("在右侧添加行内或块级自定义规则"),
                "unexpected empty custom rules banner: {txt}"
            );
            assert!(
                !txt.contains(":::card") && !txt.contains(":::columns"),
                "raw unmatched fence leaked into preview: {txt}"
            );
            assert!(
                !txt.contains("该规则归属工作区 .pica-syntax.toml"),
                "built-in rule in Global scope showed false workspace readonly reason: {txt}"
            );
            assert!(
                !txt.contains("强化学习")
                    && !txt.contains("DocumentStyleSheet")
                    && !txt.contains("零重叠排版")
                    && !txt.contains("µs"),
                "retired mixed showcase or debug timing text leaked into preview: {txt}"
            );
        }
    }

    // 3. Built-in rule banner and customize action render once at top of inspector.
    assert!(has_live_key(&rt, "syntax-studio-builtin-rule-note"));
    assert!(has_live_key(&rt, "syntax-studio-customize-builtin"));

    // 4. Header controls and preview toolbar stay cleanly on single horizontal rows.
    let r_scope = live_element(&rt, "syntax-studio-scope-0").rect;
    let r_open = live_element(&rt, STUDIO_OPEN_CONFIG_KEY).rect;
    assert!(
        (r_scope[1] - r_open[1]).abs() < 2.0,
        "header controls wrapped unexpectedly: scope={r_scope:?}, open={r_open:?}"
    );
    let r_src = live_element(&rt, "syntax-studio-preview-source-0").rect;
    let r_paper = live_element(&rt, "studio-paper").rect;
    assert!(
        (r_src[1] - r_paper[1]).abs() < 2.0,
        "preview toolbar wrapped unexpectedly: src={r_src:?}, paper={r_paper:?}"
    );
    audit_runtime(&rt).assert_clean("syntax-studio-builtin-fold-preview");

    // 5. Switching to `builtin-proof` renders cleanly as a single preview card.
    rt.with_tx(|s, _| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .syntax_studio
            .select(StudioSelection::CustomBlock {
                id: "builtin-proof".to_owned(),
                fallback_idx: 1,
            });
    });
    rt.settle();
    assert!(has_live_key(&rt, "syntax-studio-custom-block-0"));
    assert!(!has_live_key(&rt, "syntax-studio-custom-block-1"));
    audit_runtime(&rt).assert_clean("syntax-studio-builtin-proof-preview");

    // 6. Adding a Card preset selects it and renders its single-element card live.
    rt.with_tx(|s, _| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .syntax_studio
            .add_custom_block_preset(CustomBlockPreset::Card);
    });
    rt.settle();
    assert!(has_live_key(&rt, "syntax-studio-custom-block-0"));
    assert!(!has_live_key(&rt, "syntax-studio-custom-block-1"));
    audit_runtime(&rt).assert_clean("syntax-studio-card-preset-preview");
}

#[test]
fn audit_fixes_builtin_override_scope_disabled_weight_and_synthetic_utf8_preview() {
    let _locale = crate::i18n::with_test_locale(crate::i18n::SIMPLIFIED_CHINESE);
    let mut rt = TestWorkbench::new()
        .unwatched()
        .with_file("demo.md", SAMPLE_NOTE)
        .open_markdown("demo.md")
        .with_settings(|s| s.general.language = Language::SimplifiedChinese)
        .live()
        .boot_strict((1440.0, 900.0), true);

    // 1. Renaming a block rule's `fence_type` to a keyword absent from multi-byte Chinese
    //    `sample_markdown` must NOT panic or slice sample prose with foreign byte ranges.
    rt.with_tx(|s, tx| {
        open_syntax_studio(s, MAIN_WINDOW_KEY, StudioLaunchTarget::Default, Some(tx));
        let st = &mut s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().syntax_studio;
        st.preview_source = super::StudioPreviewSource::Showcase;
        st.add_custom_block_preset(CustomBlockPreset::Card);
        assert!(st.mutate_selected_block(|r| {
            r.fence_type = "theorem".to_owned();
            r.name = "定理".to_owned();
        }));
    });
    rt.settle();
    let sample_texts: Vec<String> = rt
        .elements()
        .into_iter()
        .filter(|e| {
            !e.exiting && e.path.contains("/syntax-studio-custom-block-0/") && e.text.is_some()
        })
        .filter_map(|e| e.text)
        .collect();
    assert!(
        sample_texts.iter().any(|t| t.contains("定理"))
            && sample_texts.iter().any(|t| t.contains("示例正文内容")),
        "synthetic block sample must render UTF-8 Chinese cleanly: {sample_texts:?}"
    );
    assert!(has_live_key(&rt, "syntax-studio-custom-block-0"));
    audit_runtime(&rt).assert_clean("syntax-studio-synthetic-theorem-utf8");

    // 2. Global `builtin-fold` override shows toggle/delete in Global scope, NOT in Workspace scope.
    rt.with_tx(|s, _| {
        let st = &mut s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().syntax_studio;
        assert!(st.customize_builtin_block("builtin-fold"));
    });
    rt.settle();
    assert!(has_live_key(&rt, "syntax-studio-toggle-block-builtin-fold"));
    assert!(has_live_key(&rt, "syntax-studio-delete-block-builtin-fold"));

    rt.with_tx(|s, _| {
        let st = &mut s.windows.get_mut(MAIN_WINDOW_KEY).unwrap().syntax_studio;
        st.apply_scope_switch_unchecked(StudioScope::Workspace);
        st.select(StudioSelection::Builtin(SyntaxStyleTarget::H1));
    });
    rt.settle();
    assert!(!has_live_key(
        &rt,
        "syntax-studio-toggle-block-builtin-fold"
    ));
    assert!(!has_live_key(
        &rt,
        "syntax-studio-delete-block-builtin-fold"
    ));

    // 3. Built-in block weight options are genuinely disabled in Workspace scope.
    assert!(
        live_element(&rt, "studio-builtin-weight-0").disabled,
        "weight radio buttons must be disabled when built-in style is read-only in Workspace scope"
    );

    // 4. Built-in inline switches do not spam duplicate disabled-reason banners below each control.
    rt.with_tx(|s, _| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .syntax_studio
            .select(StudioSelection::Builtin(SyntaxStyleTarget::Strong));
    });
    rt.settle();
    assert!(!has_live_key(&rt, "studio-inline-italic-disabled-reason"));
    assert!(!has_live_key(
        &rt,
        "studio-inline-underline-disabled-reason"
    ));
    assert!(has_live_key(&rt, "syntax-studio-builtin-readonly-note"));
    audit_runtime(&rt).assert_clean("syntax-studio-workspace-readonly-builtin");
}
