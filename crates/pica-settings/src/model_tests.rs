use super::*;

fn assert_field_err(settings: &Settings, expected: &str) {
    let err = settings.validate().expect_err(expected);
    assert_eq!(err.field(), Some(expected), "{err}");
}

#[test]
fn defaults_are_valid_and_round_trip() {
    let settings = Settings::default();
    let encoded = settings.to_toml().expect("serialize");
    let decoded = Settings::from_toml(&encoded).expect("parse");
    assert_eq!(decoded, settings);
    assert_eq!(decoded.version, SETTINGS_VERSION);
    assert_eq!(decoded.files.asset_directory, ".pica-assets");
    assert!(!encoded.contains("[export]"), "{encoded}");
}

#[test]
fn plugin_migrations_preserve_opt_in_defaults_and_explicit_choices() {
    let defaults = Settings::default().plugins;
    assert!(defaults.enabled("backup_sync"));
    assert!(!defaults.enabled("feishu"));
    for &(_, ids) in PLUGIN_MIGRATIONS {
        for &id in ids {
            // `github` later became default-on together with the GitHub Manager.
            assert_eq!(
                defaults.enabled(id),
                id == "github",
                "{id} default on fresh install"
            );
        }
    }

    // Pre-v8 without `[plugins]` enables feishu; explicit false choices stay false.
    let v7 = Settings::from_toml("version = 7\n[feishu]\ncli_path = ''\n").expect("v7 settings");
    assert!(v7.plugins.enabled("feishu"));
    assert!(!v7.plugins.enabled("git"));

    // Every threshold in PLUGIN_MIGRATIONS enables its batch while honoring explicit overrides.
    for &(min_version, ids) in PLUGIN_MIGRATIONS {
        let prior = min_version - 1;
        let disabled = ids[0];
        let toml = format!("version = {prior}\n[plugins]\n{disabled} = false\n");
        let upgraded = Settings::from_toml(&toml).expect("upgrade prior version");
        assert_eq!(upgraded.version, SETTINGS_VERSION);
        for &id in ids {
            assert_eq!(
                upgraded.plugins.enabled(id),
                id != disabled,
                "v{prior} {id}"
            );
        }
        let saved = upgraded.to_toml().expect("serialize upgraded");
        assert_eq!(Settings::from_toml(&saved).expect("reload"), upgraded);
    }

    // Unknown / retired plugin IDs round-trip cleanly; v14 migrates legacy `mcp.enabled`
    // into `live_mcp` without auto-enabling the removed `"git"` plugin.
    let v14 = Settings::from_toml(
        "version = 14\n[mcp]\nenabled = false\nwrite_mode = 'auto_apply'\n\
             [plugins]\n'example.preview' = true\nformatter = false\n",
    )
    .expect("v14 settings");
    assert!(v14.plugins.enabled("example.preview"));
    assert!(!v14.plugins.enabled("formatter"));
    assert!(!v14.plugins.enabled("live_mcp"));
    assert!(!v14.plugins.enabled("git"));
    assert_eq!(v14.mcp.write_mode, McpWriteMode::AutoApply);
    let saved = v14.to_toml().expect("save v14");
    assert_eq!(Settings::from_toml(&saved).expect("reload v14"), v14);
}

#[test]
fn pushes_use_git_push_until_the_user_picks_send_pack() {
    assert_eq!(Settings::default().git, GitSettings::default());
    assert_eq!(GitSettings::default().push_command, PushCommand::Push);

    let old = Settings::from_toml("version = 7\n[files]\nauto_save = 'off'\n").expect("old file");
    assert_eq!(old.git, GitSettings::default());
    assert_eq!(old.files.auto_save, AutoSaveMode::Off);

    let chosen = Settings::from_toml("[git]\npush_command = 'send-pack'\n").expect("send-pack");
    assert_eq!(chosen.git.push_command, PushCommand::SendPack);
    let encoded = chosen.to_toml().expect("serialize");
    assert!(
        encoded.contains("[git]\npush_command = \"send-pack\""),
        "{encoded}"
    );
    assert_eq!(Settings::from_toml(&encoded).expect("parse"), chosen);
    assert_eq!(
        Settings::from_toml("[git]\npush_command = 'push'\n")
            .expect("push")
            .git
            .push_command,
        PushCommand::Push
    );
    for bad in [
        "[git]\npush_command = 'sendpack'\n",
        "[git]\npush_command = 'SendPack'\n",
        "[git]\npush_command = 'fetch'\n",
        "[git]\npush_command = 1\n",
        "[git]\nunknown = true\n",
    ] {
        assert!(
            matches!(Settings::from_toml(bad), Err(SettingsError::Corrupt(_))),
            "{bad}"
        );
    }
}

#[test]
fn asset_directories_and_auto_save_validate_and_round_trip() {
    assert_eq!(FilesSettings::default().auto_save, AutoSaveMode::AfterDelay);
    assert_eq!(FilesSettings::default().auto_save_delay_ms, 1_000);
    assert!(!FilesSettings::default().auto_clean_orphan_media);

    let omitted = Settings::from_toml("[files]\nauto_save = 'off'\n").expect("omitted key");
    assert!(!omitted.files.auto_clean_orphan_media);
    let enabled = Settings::from_toml("[files]\nauto_clean_orphan_media = true\n").expect("true");
    assert!(enabled.files.auto_clean_orphan_media);
    assert!(
        Settings::from_toml(&enabled.to_toml().expect("serialize"))
            .expect("round-trip")
            .files
            .auto_clean_orphan_media
    );

    let settings =
        Settings::from_toml("[files]\nasset_directory = '资源 files'\n").expect("valid directory");
    assert_eq!(settings.files.asset_directory, "资源 files");
    for directory in ["", "/tmp", "../outside", "a//b", "a\\b", "."] {
        let mut s = Settings::default();
        s.files.asset_directory = directory.to_owned();
        assert_field_err(&s, "files.asset_directory");
    }

    for (name, mode) in [
        ("off", AutoSaveMode::Off),
        ("after_delay", AutoSaveMode::AfterDelay),
        ("on_focus_change", AutoSaveMode::OnFocusChange),
    ] {
        let source = format!("[files]\nauto_save = '{name}'\nauto_save_delay_ms = 2500\n");
        let s = Settings::from_toml(&source).expect(name);
        assert_eq!(s.files.auto_save, mode);
        assert_eq!(s.files.auto_save_delay_ms, 2500);
        assert_eq!(
            Settings::from_toml(&s.to_toml().expect("serialize")).expect(name),
            s
        );
    }
    for delay in [0, 200, 999, 60_001, u32::MAX] {
        let mut s = Settings::default();
        s.files.auto_save_delay_ms = delay;
        assert_field_err(&s, "files.auto_save_delay_ms");
    }
    for delay in [1_000, 1_001, 60_000] {
        let mut s = Settings::default();
        s.files.auto_save_delay_ms = delay;
        assert!(s.validate().is_ok());
    }
    assert!(Settings::from_toml("[files]\nauto_save = 'sometimes'\n").is_err());
}

#[test]
fn early_schema_migrations_handle_root_theme_export_and_section_defaults() {
    // v0..v3 move root `theme` into `[appearance]` without losing existing values.
    for input in [
        "theme = 'dark'\n[typography]\nfont_size = 18.0\n",
        "version = 1\ntheme = 'dark'\n[typography]\nfont_size = 18.0\n",
        "version = 2\ntheme = 'dark'\n[typography]\nfont_size = 18.0\nletter_spacing = 1.0\n",
        "version = 3\ntheme = 'dark'\n[general]\nlanguage = 'zh-CN'\n[typography]\nfont_size = 18.0\n",
    ] {
        let s = Settings::from_toml(input).expect(input);
        assert_eq!(s.version, SETTINGS_VERSION);
        assert_eq!(s.appearance.theme, ThemeSetting::Dark);
        assert_eq!(s.typography.font_size, 18.0);
        let doc: toml::Value = toml::from_str(&s.to_toml().expect("ser")).expect("toml");
        assert!(doc.get("theme").is_none());
    }

    // v6 drops `[export].pandoc_path` and preserves everything else; unknown/current `[export]` fails.
    let v6 = Settings::from_toml(
            "version = 6\n[general]\nlanguage = 'zh-CN'\n[typography]\nfont_size = 18.0\n\
             [layout]\nsidebar_width = 300.0\n[export]\npandoc_path = '/home/用户/.local/bin/pandoc'\n",
        )
        .expect("v6 with pandoc_path");
    assert_eq!(v6.general.language, Language::SimplifiedChinese);
    assert_eq!(v6.layout.sidebar_width, 300.0);
    let encoded = v6.to_toml().expect("ser v6");
    assert!(!encoded.contains("pandoc") && !encoded.lines().any(|l| l == "[export]"));
    assert_eq!(Settings::from_toml(&encoded).expect("reload v6"), v6);

    let mut migrated_defaults = Settings::default();
    migrated_defaults.plugins.set_enabled("feishu", true);
    for &(_, ids) in PLUGIN_MIGRATIONS {
        for &id in ids {
            migrated_defaults.plugins.set_enabled(id, true);
        }
    }
    migrated_defaults.plugins.set_enabled("live_mcp", true);
    for input in [
        "version = 6\n[export]\npandoc_path = ''\n",
        "version = 6\n[export]\n",
        "version = 5\n[files]\n",
    ] {
        assert_eq!(
            Settings::from_toml(input).expect(input),
            migrated_defaults,
            "{input}"
        );
    }

    for bad in [
        "version = 6\n[export]\npandoc_path = '/x'\npdf_engine = 'typst'\n",
        "version = 6\n[export]\nextra = 1\n",
        "version = 6\nexport = 3\n",
        "version = 7\n[export]\npandoc_path = '/x'\n",
        "version = 8\n[export]\npandoc_path = '/x'\n",
    ] {
        assert!(Settings::from_toml(bad).is_err(), "{bad}");
    }

    // Each section defaults independently and serializes under its own TOML table.
    let v4 = Settings::from_toml("version = 4\n[typography]\nfont_size = 18.0\n")
        .expect("v4 section defaults");
    assert_eq!(v4.general, GeneralSettings::default());
    assert_eq!(v4.layout, LayoutSettings::default());
    let encoded = v4.to_toml().expect("ser v4");
    for section in [
        "general",
        "appearance",
        "typography",
        "layout",
        "editor",
        "files",
        "git",
        "mcp",
    ] {
        assert!(encoded.contains(&format!("[{section}]")), "{encoded}");
    }
}

#[test]
fn legacy_agent_and_mcp_credentials_sections_still_parse_cleanly() {
    let legacy = "\
version = 18
[agent]
[mcp]
write_mode = \"auto_apply\"
allow_agent_review = true
credentials = []
";
    let decoded = Settings::from_toml(legacy).expect("legacy credentials array");
    assert_eq!(decoded.mcp.write_mode, McpWriteMode::AutoApply);
    assert!(decoded.mcp.allow_agent_review);

    let legacy_table = "\
version = 18
[mcp]
write_mode = \"read_only\"
[[mcp.credentials]]
principal = \"0123456789abcdef0123456789abcdef\"
role = \"author\"
credential_id = \"0123456789abcdef0123456789abcdef\"
digest = \"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\"
";
    assert_eq!(
        Settings::from_toml(legacy_table)
            .expect("legacy [[mcp.credentials]]")
            .mcp
            .write_mode,
        McpWriteMode::ReadOnly
    );
    assert_eq!(
        Settings::from_toml("version = 18\n[mcp.credentials]\nlegacy = true\n")
            .expect("legacy [mcp.credentials]")
            .mcp,
        McpSettings::default()
    );
}

#[test]
fn mcp_layout_language_theme_and_backup_round_trip_and_reject_bad_inputs() {
    let defaults = Settings::from_toml("version = 7\n[mcp]\n").expect("default MCP");
    assert!(defaults.plugins.enabled("live_mcp"));
    assert_eq!(defaults.mcp.write_mode, McpWriteMode::InlineReview);
    for (mode, written) in [
        (McpWriteMode::ReadOnly, "read_only"),
        (McpWriteMode::InlineReview, "inline_review"),
        (McpWriteMode::ReviewRequired, "review_required"),
        (McpWriteMode::AutoApply, "auto_apply"),
    ] {
        let mut s = Settings::default();
        s.plugins.set_enabled("live_mcp", false);
        s.mcp.write_mode = mode;
        let encoded = s.to_toml().expect("ser mcp");
        assert!(encoded.contains("live_mcp = false"));
        assert!(encoded.contains(&format!("write_mode = \"{written}\"")));
        assert_eq!(Settings::from_toml(&encoded).expect("parse mcp"), s);
    }

    for (language, written) in [
        (Language::System, "system"),
        (Language::English, "en"),
        (Language::SimplifiedChinese, "zh-CN"),
    ] {
        let mut s = Settings::default();
        s.general.language = language;
        let encoded = s.to_toml().expect("ser lang");
        assert!(encoded.contains(&format!("language = \"{written}\"")));
        assert_eq!(Settings::from_toml(&encoded).expect("parse lang"), s);
    }

    let mut s = Settings::default();
    s.appearance.theme = ThemeSetting::System;
    s.layout.sidebar_width = 384.0;
    s.layout.sidebar_collapsed = true;
    s.plugins.set_enabled("backup_sync", false);
    let encoded = s.to_toml().expect("ser");
    assert!(encoded.contains("theme = \"system\""));
    let decoded = Settings::from_toml(&encoded).expect("reload");
    assert_eq!(decoded, s);
    assert!(!decoded.plugins.enabled("backup_sync"));

    for width in [f32::NAN, 179.0, 601.0] {
        let mut bad = Settings::default();
        bad.layout.sidebar_width = width;
        assert_field_err(&bad, "layout.sidebar_width");
    }

    for corrupt in [
        "version = 4\ntheme = 'dark'\n",
        "version = 4\n[appearance]\nunknown = true\n",
        "version = 4\n[editor]\nunknown = true\n",
        "version = 4\n[files]\nunknown = true\n",
        "version = 4\n[agent]\nunknown = true\n",
        "version = 4\n[mcp]\nunknown = true\n",
        "version = 5\n[layout]\nunknown = true\n",
        "version = 3\n[general]\nlanguage = 'fr'\n",
        "version = 3\n[general]\nlanguage = 'zh-TW'\n",
        "version = 3\n[general]\nunknown = true\n",
        "[not toml",
        "version = 1\nunknown = true\n",
    ] {
        assert!(
            matches!(Settings::from_toml(corrupt), Err(SettingsError::Corrupt(_))),
            "{corrupt}"
        );
    }
    assert!(matches!(
        Settings::from_toml("version = 99\n"),
        Err(SettingsError::UnsupportedVersion(v)) if v == "99"
    ));
    assert!(matches!(
        Settings::from_toml("version = 'later'\n"),
        Err(SettingsError::UnsupportedVersion(_))
    ));
}

#[test]
fn typography_styles_and_font_families_round_trip_and_validate() {
    for (field, value) in [
        ("font_size", f32::NAN),
        ("font_size", 9.0),
        ("font_size", 33.0),
        ("line_height", f32::INFINITY),
        ("line_height", 1.1),
        ("line_height", 2.3),
        ("paragraph_spacing", -0.1),
        ("paragraph_spacing", 32.1),
        ("leaf_spacing", f32::NAN),
        ("leaf_spacing", -0.1),
        ("leaf_spacing", 32.1),
        ("letter_spacing", f32::INFINITY),
        ("letter_spacing", -0.1),
        ("letter_spacing", 4.1),
    ] {
        let mut s = Settings::default();
        match field {
            "font_size" => s.typography.font_size = value,
            "line_height" => s.typography.line_height = value,
            "paragraph_spacing" => s.typography.paragraph_spacing = value,
            "leaf_spacing" => s.typography.leaf_spacing = value,
            "letter_spacing" => s.typography.letter_spacing = value,
            _ => unreachable!("unknown test field"),
        }
        assert!(matches!(
            s.validate(),
            Err(SettingsError::OutOfRange { field: actual, .. }) if actual == format!("typography.{field}")
        ));
    }

    let mut s = Settings::default();
    assert_eq!(s.appearance.accent, AccentPalette::Indigo);
    assert!(s.styles.is_empty());
    assert!(!s.to_toml().expect("default toml").contains("font_family"));

    s.appearance.accent = AccentPalette::Coral;
    s.styles.strong.color = Some("amber".to_owned());
    s.styles.strong.background = Some("#3b2f1d".to_owned());
    s.styles.strong.font_scale = Some(1.04);
    s.styles.h1.font_scale = Some(1.9);
    s.styles.h1.margin_top = Some(28.0);
    s.styles.h1.border_bottom = Some(1.0);
    s.styles.quote.border_left = Some(4.0);
    s.styles.quote.padding_x = Some(18.0);
    s.typography.font_family = Some("Georgia, PingFang SC, serif".to_owned());
    s.typography.mono_font_family = Some("JetBrains Mono, ui-monospace".to_owned());
    let encoded = s.to_toml().expect("serialize custom styles and fonts");
    assert!(encoded.contains("accent = \"coral\""));
    assert!(encoded.contains("[styles.strong]") && encoded.contains("[styles.h1]"));
    assert!(encoded.contains("font_family = \"Georgia, PingFang SC, serif\""));
    assert!(encoded.contains("mono_font_family = \"JetBrains Mono, ui-monospace\""));
    assert_eq!(Settings::from_toml(&encoded).expect("parse"), s);

    let mut bad_color = Settings::default();
    bad_color.styles.strong.color = Some("not-a-color!".to_owned());
    assert_field_err(&bad_color, "styles.strong");

    let mut bad_scale = Settings::default();
    bad_scale.styles.h1.font_scale = Some(9.0);
    assert_field_err(&bad_scale, "styles.h1");

    for bad in [
        "",
        "   ",
        "Inter\nInjected",
        &"A".repeat(FONT_FAMILY_MAX_BYTES + 1),
    ] {
        let mut invalid = Settings::default();
        invalid.typography.font_family = Some(bad.to_owned());
        assert_field_err(&invalid, "typography.font_family");
    }
}

#[test]
fn spell_check_level_round_trips_and_defaults_compatibly() {
    let legacy = "version = 18\n[editor]\ndefault_markdown_view = \"live\"\n";
    let parsed = Settings::from_toml(legacy).expect("parse legacy v18 without spell_check");
    assert_eq!(parsed.editor.spell_check, SpellCheckLevel::Off);
    assert!(!parsed.editor.spell_check.is_enabled());

    for (level, token) in [
        (SpellCheckLevel::Off, "spell_check = \"off\""),
        (SpellCheckLevel::SystemOnly, "spell_check = \"system_only\""),
        (
            SpellCheckLevel::SystemAndGrammar,
            "spell_check = \"system_and_grammar\"",
        ),
    ] {
        let mut s = Settings::default();
        s.editor.spell_check = level;
        let toml = s.to_toml().expect("serialize");
        assert!(toml.contains(token), "expected {token} in:\n{toml}");
        assert_eq!(Settings::from_toml(&toml).expect("roundtrip"), s);
    }
    assert!(SpellCheckLevel::SystemOnly.uses_system_spell());
    assert!(!SpellCheckLevel::SystemOnly.uses_offline_grammar());
    assert!(SpellCheckLevel::SystemAndGrammar.uses_system_spell());
    assert!(SpellCheckLevel::SystemAndGrammar.uses_offline_grammar());
}

#[test]
fn ime_indicator_preferences_round_trip_and_default_compatibly() {
    let legacy = "version = 18\n[editor]\ndefault_markdown_view = \"live\"\n";
    let parsed = Settings::from_toml(legacy).expect("parse legacy v18 without ime_indicator");
    assert_eq!(parsed.editor.ime_indicator_mode, ImeIndicatorMode::Always);
    assert_eq!(
        parsed.editor.ime_indicator_position,
        ImeIndicatorPosition::Caret
    );

    for (mode, token) in [
        (ImeIndicatorMode::Off, "ime_indicator_mode = \"off\""),
        (
            ImeIndicatorMode::OnSwitch,
            "ime_indicator_mode = \"on_switch\"",
        ),
        (ImeIndicatorMode::Always, "ime_indicator_mode = \"always\""),
    ] {
        let mut s = Settings::default();
        s.editor.ime_indicator_mode = mode;
        let toml = s.to_toml().expect("serialize");
        assert!(toml.contains(token), "expected {token} in:\n{toml}");
        assert_eq!(Settings::from_toml(&toml).expect("roundtrip"), s);
    }

    for (pos, token) in [
        (
            ImeIndicatorPosition::Caret,
            "ime_indicator_position = \"caret\"",
        ),
        (
            ImeIndicatorPosition::Corner,
            "ime_indicator_position = \"corner\"",
        ),
    ] {
        let mut s = Settings::default();
        s.editor.ime_indicator_position = pos;
        let toml = s.to_toml().expect("serialize");
        assert!(toml.contains(token), "expected {token} in:\n{toml}");
        assert_eq!(Settings::from_toml(&toml).expect("roundtrip"), s);
    }
}
