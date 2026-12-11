//! Declarative appearance, typography, and syntax-block style CLI (`pica style`).
//!
//! Reads and atomically persists the canonical user `settings.toml` (honoring
//! `PICA_CONFIG_DIR` or `--config-dir`) and notifies a running Pica desktop over
//! local Unix IPC (`ui_reload_settings`) so changes render immediately without
//! restarting the app.

use std::io::Write;
use std::path::Path;

use pica_settings::{
    AccentPalette, Settings, SettingsStore, StylePresetId, StyleSnippet, SyntaxStylesSettings,
    ThemeSetting,
};
use serde_json::{Value, json};

use crate::cli::{StyleAction, StyleArgs};
use crate::commands::control::notify_settings_reloaded;
use crate::commands::{Outcome, open_settings_store};
use crate::error::CliError;
use crate::output::write_json_pretty;

fn theme_slug(theme: ThemeSetting) -> &'static str {
    match theme {
        ThemeSetting::System => "system",
        ThemeSetting::Light => "light",
        ThemeSetting::Dark => "dark",
    }
}

fn parse_theme_slug(raw: &str) -> Result<ThemeSetting, CliError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "system" => Ok(ThemeSetting::System),
        "light" => Ok(ThemeSetting::Light),
        "dark" => Ok(ThemeSetting::Dark),
        other => Err(CliError::Usage(format!(
            "unknown theme '{other}' (expected system, light, or dark)"
        ))),
    }
}

fn active_preset_slug(settings: &Settings) -> Option<&'static str> {
    StylePresetId::ALL
        .into_iter()
        .find(|p| p.matches_settings(settings))
        .map(StylePresetId::slug)
}

fn style_summary_json(
    settings: &Settings,
    config_path: Option<&Path>,
    live_reloaded: Option<bool>,
) -> Result<Value, CliError> {
    let styles_val = serde_json::to_value(&settings.styles)?;
    let mut obj = serde_json::Map::new();
    if let Some(path) = config_path {
        obj.insert("config_path".to_owned(), json!(path.display().to_string()));
    }
    obj.insert(
        "theme".to_owned(),
        json!(theme_slug(settings.appearance.theme)),
    );
    obj.insert(
        "accent".to_owned(),
        json!(settings.appearance.accent.slug()),
    );
    obj.insert("preset".to_owned(), json!(active_preset_slug(settings)));
    obj.insert(
        "typography".to_owned(),
        json!({
            "font_size": settings.typography.font_size,
            "line_height": settings.typography.line_height,
            "paragraph_spacing": settings.typography.paragraph_spacing,
            "leaf_spacing": settings.typography.leaf_spacing,
            "letter_spacing": settings.typography.letter_spacing,
            "font_family": settings.typography.font_family,
            "mono_font_family": settings.typography.mono_font_family,
        }),
    );
    obj.insert("styles".to_owned(), styles_val);
    if let Some(reloaded) = live_reloaded {
        obj.insert("live_reloaded".to_owned(), json!(reloaded));
    }
    Ok(Value::Object(obj))
}

fn save_and_notify(
    store: &mut SettingsStore,
    next: Settings,
    ipc_dir: Option<&Path>,
    dry_run: bool,
) -> Result<(Settings, bool), CliError> {
    let encoded = next
        .to_toml()
        .map_err(|err| CliError::Usage(err.to_string()))?;
    if dry_run {
        return Ok((next, false));
    }
    let change = store
        .save(next)
        .map_err(|err| CliError::Usage(err.to_string()))?;
    let reloaded = notify_settings_reloaded(ipc_dir, &encoded);
    Ok((change.current, reloaded))
}

fn clear_or_str(raw: &str) -> Option<&str> {
    let t = raw.trim();
    if t.is_empty()
        || t.eq_ignore_ascii_case("default")
        || t.eq_ignore_ascii_case("none")
        || t.eq_ignore_ascii_case("unset")
    {
        None
    } else {
        Some(t)
    }
}

/// Runs `pica style <ACTION>`.
pub fn run(args: &StyleArgs, output: &mut dyn Write) -> Result<Outcome, CliError> {
    let mut store = open_settings_store(args.settings.config_dir.as_deref());
    let config_path = store.path().map(Path::to_path_buf);

    match &args.action {
        StyleAction::Get { toml } => {
            let settings = store.settings();
            if *toml {
                let snippet = StyleSnippet::from_settings(settings)
                    .to_toml()
                    .map_err(|err| CliError::Usage(err.to_string()))?;
                output
                    .write_all(snippet.as_bytes())
                    .map_err(|e| CliError::io("writing output", e))?;
                if !snippet.ends_with('\n') {
                    writeln!(output).map_err(|e| CliError::io("writing output", e))?;
                }
            } else if args.settings.json {
                let payload = style_summary_json(settings, config_path.as_deref(), None)?;
                write_json_pretty(output, &payload)?;
            } else {
                writeln!(output, "theme: {}", theme_slug(settings.appearance.theme))
                    .map_err(|e| CliError::io("writing output", e))?;
                writeln!(output, "accent: {}", settings.appearance.accent.slug())
                    .map_err(|e| CliError::io("writing output", e))?;
                writeln!(
                    output,
                    "preset: {}",
                    active_preset_slug(settings).unwrap_or("custom")
                )
                .map_err(|e| CliError::io("writing output", e))?;
                writeln!(
                    output,
                    "typography: font_size={} line_height={} paragraph_spacing={} font_family={} mono_font_family={}",
                    settings.typography.font_size,
                    settings.typography.line_height,
                    settings.typography.paragraph_spacing,
                    settings
                        .typography
                        .font_family
                        .as_deref()
                        .unwrap_or("(default)"),
                    settings
                        .typography
                        .mono_font_family
                        .as_deref()
                        .unwrap_or("(default)"),
                )
                .map_err(|e| CliError::io("writing output", e))?;
            }
            Ok(Outcome::Success)
        }
        StyleAction::Presets => {
            let items: Vec<Value> = StylePresetId::ALL
                .into_iter()
                .map(|p| {
                    let (lh, para) = p.typography_rhythm();
                    json!({
                        "name": p.slug(),
                        "accent": p.accent().slug(),
                        "line_height": lh,
                        "paragraph_spacing": para,
                    })
                })
                .collect();
            if args.settings.json {
                write_json_pretty(output, &json!({ "presets": items }))?;
            } else {
                for p in StylePresetId::ALL {
                    let (lh, para) = p.typography_rhythm();
                    writeln!(
                        output,
                        "{:<15} accent={:<9} line_height={:.2} paragraph_spacing={:.0}",
                        p.slug(),
                        p.accent().slug(),
                        lh,
                        para
                    )
                    .map_err(|e| CliError::io("writing output", e))?;
                }
            }
            Ok(Outcome::Success)
        }
        StyleAction::Preset { name } => {
            let preset = StylePresetId::from_slug(name).ok_or_else(|| {
                let valid = StylePresetId::ALL
                    .iter()
                    .map(|p| p.slug())
                    .collect::<Vec<_>>()
                    .join(", ");
                CliError::Usage(format!("unknown style preset '{name}' (expected: {valid})"))
            })?;
            let mut next = store.settings().clone();
            preset.apply_to(&mut next);
            let (saved, live_reloaded) = save_and_notify(
                &mut store,
                next,
                args.settings.ipc_dir.as_deref(),
                args.settings.dry_run,
            )?;
            if args.settings.json {
                let mut payload =
                    style_summary_json(&saved, config_path.as_deref(), Some(live_reloaded))?;
                if args.settings.dry_run
                    && let Some(obj) = payload.as_object_mut()
                {
                    obj.insert("dry_run".to_owned(), Value::Bool(true));
                    obj.insert("saved".to_owned(), Value::Bool(false));
                }
                write_json_pretty(output, &payload)?;
            } else {
                let verb = if args.settings.dry_run {
                    "would apply"
                } else {
                    "applied"
                };
                writeln!(
                    output,
                    "{verb} style preset '{}' (accent={}, live_reloaded={})",
                    preset.slug(),
                    saved.appearance.accent.slug(),
                    live_reloaded
                )
                .map_err(|e| CliError::io("writing output", e))?;
            }
            Ok(Outcome::Success)
        }
        StyleAction::Set { key, value } => {
            let mut next = store.settings().clone();
            let norm = key.trim().to_ascii_lowercase().replace('-', "_");
            match norm.as_str() {
                "accent" | "appearance.accent" => {
                    next.appearance.accent = AccentPalette::from_slug(value).ok_or_else(|| {
                        let valid = AccentPalette::ALL
                            .iter()
                            .map(|a| a.slug())
                            .collect::<Vec<_>>()
                            .join(", ");
                        CliError::Usage(format!("unknown accent '{value}' (expected: {valid})"))
                    })?;
                }
                "theme" | "appearance.theme" => {
                    next.appearance.theme = parse_theme_slug(value)?;
                }
                "font_size" | "typography.font_size" => {
                    next.typography.font_size = value.trim().parse::<f32>().map_err(|_| {
                        CliError::Usage(format!("font_size must be a number, got '{value}'"))
                    })?;
                }
                "line_height" | "typography.line_height" => {
                    next.typography.line_height = value.trim().parse::<f32>().map_err(|_| {
                        CliError::Usage(format!("line_height must be a number, got '{value}'"))
                    })?;
                }
                "paragraph_spacing" | "typography.paragraph_spacing" => {
                    next.typography.paragraph_spacing =
                        value.trim().parse::<f32>().map_err(|_| {
                            CliError::Usage(format!(
                                "paragraph_spacing must be a number, got '{value}'"
                            ))
                        })?;
                }
                "leaf_spacing" | "typography.leaf_spacing" => {
                    next.typography.leaf_spacing = value.trim().parse::<f32>().map_err(|_| {
                        CliError::Usage(format!("leaf_spacing must be a number, got '{value}'"))
                    })?;
                }
                "letter_spacing" | "typography.letter_spacing" => {
                    next.typography.letter_spacing = value.trim().parse::<f32>().map_err(|_| {
                        CliError::Usage(format!("letter_spacing must be a number, got '{value}'"))
                    })?;
                }
                "font_family" | "typography.font_family" => {
                    next.typography.font_family = clear_or_str(value).map(str::to_owned);
                }
                "mono_font_family" | "typography.mono_font_family" => {
                    next.typography.mono_font_family = clear_or_str(value).map(str::to_owned);
                }
                other => {
                    let stripped = other.strip_prefix("styles.").unwrap_or(other);
                    let Some((target, prop)) = stripped.split_once('.') else {
                        return Err(CliError::Usage(format!(
                            "invalid style key '{key}': expected accent, theme, typography.<field>, or <target>.<property> (e.g. strong.color, h1.border_left)"
                        )));
                    };
                    next.styles
                        .set_field(target, prop, Some(value))
                        .map_err(CliError::Usage)?;
                }
            }
            let (saved, live_reloaded) = save_and_notify(
                &mut store,
                next,
                args.settings.ipc_dir.as_deref(),
                args.settings.dry_run,
            )?;
            if args.settings.json {
                let mut payload =
                    style_summary_json(&saved, config_path.as_deref(), Some(live_reloaded))?;
                if args.settings.dry_run
                    && let Some(obj) = payload.as_object_mut()
                {
                    obj.insert("dry_run".to_owned(), Value::Bool(true));
                    obj.insert("saved".to_owned(), Value::Bool(false));
                }
                write_json_pretty(output, &payload)?;
            } else {
                let verb = if args.settings.dry_run {
                    "would update"
                } else {
                    "updated"
                };
                writeln!(
                    output,
                    "{verb} {key} = {value} (live_reloaded={live_reloaded})"
                )
                .map_err(|e| CliError::io("writing output", e))?;
            }
            Ok(Outcome::Success)
        }
        StyleAction::Reset { target } => {
            let mut next = store.settings().clone();
            if let Some(target_name) = target.as_deref() {
                next.styles
                    .reset_target(target_name)
                    .map_err(CliError::Usage)?;
            } else {
                next.appearance.accent = AccentPalette::default();
                next.styles = SyntaxStylesSettings::default();
                next.typography.font_family = None;
                next.typography.mono_font_family = None;
            }
            let (saved, live_reloaded) = save_and_notify(
                &mut store,
                next,
                args.settings.ipc_dir.as_deref(),
                args.settings.dry_run,
            )?;
            if args.settings.json {
                let mut payload =
                    style_summary_json(&saved, config_path.as_deref(), Some(live_reloaded))?;
                if args.settings.dry_run
                    && let Some(obj) = payload.as_object_mut()
                {
                    obj.insert("dry_run".to_owned(), Value::Bool(true));
                    obj.insert("saved".to_owned(), Value::Bool(false));
                }
                write_json_pretty(output, &payload)?;
            } else {
                let verb = if args.settings.dry_run {
                    "would reset"
                } else {
                    "reset"
                };
                writeln!(
                    output,
                    "{verb} {} (live_reloaded={live_reloaded})",
                    target.as_deref().unwrap_or("all styles")
                )
                .map_err(|e| CliError::io("writing output", e))?;
            }
            Ok(Outcome::Success)
        }
    }
}
