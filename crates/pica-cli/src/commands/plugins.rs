//! `pica plugins`: inspect and toggle official built-in plugins, Layer 0
//! declarative TOML packs/actions, and external Layer 1/2 plugins (`plugin.toml`)
//! from the CLI, consuming the single canonical catalog and discovery engines in
//! `pica-settings`.

use std::io::Write;
use std::path::Path;

use pica_settings::{
    OFFICIAL_PLUGINS, SettingsStore, default_enabled_for_plugin, discover_external_plugins,
    discover_pack_manifests,
};
use serde::Serialize;
use serde_json::json;

use crate::cli::{PluginsAction, PluginsArgs};
use crate::commands::control::notify_settings_reloaded;
use crate::commands::{Outcome, open_settings_store, open_user_settings_if_allowed};
use crate::error::CliError;
use crate::output::{write_json_pretty, write_line};

#[derive(Serialize)]
struct PluginEntryOut {
    id: String,
    layer: String,
    category: String,
    enabled: bool,
    explicit: Option<bool>,
    description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    memory_bytes: Option<usize>,
}

/// Checks `[plugins]` in the user's `settings.toml` (`PICA_CONFIG_DIR` or
/// platform config directory) and rejects execution when `plugin_id` has been
/// explicitly disabled (`<plugin_id> = false`).
///
/// # Errors
///
/// Returns [`CliError::Usage`] with an actionable re-enable instruction when
/// `plugin_id` is explicitly disabled.
pub fn ensure_plugin_allowed(plugin_id: &str) -> Result<(), CliError> {
    let store = open_user_settings_if_allowed();
    if store.settings().plugins.explicit_enabled(plugin_id) == Some(false) {
        return Err(CliError::Usage(format!(
            "plugin '{plugin_id}' is disabled in settings.toml; run `pica plugins enable {plugin_id}` to re-enable it"
        )));
    }
    Ok(())
}

/// Runs `pica plugins <action>`.
///
/// # Errors
///
/// Returns a settings persistence, validation, or IO error.
pub fn run(args: &PluginsArgs, output: &mut dyn Write) -> Result<Outcome, CliError> {
    let mut store = open_settings_store(args.settings.config_dir.as_deref());
    match &args.action {
        PluginsAction::List { workspace } => {
            let plugins_cfg = &store.settings().plugins;
            let mut entries = Vec::new();

            for item in OFFICIAL_PLUGINS {
                let explicit = plugins_cfg.explicit_enabled(item.id);
                let enabled = explicit.unwrap_or(item.default_enabled);
                entries.push(PluginEntryOut {
                    id: item.id.to_owned(),
                    layer: "official".to_owned(),
                    category: item.category.slug().to_owned(),
                    enabled,
                    explicit,
                    description: item.cli_description.to_owned(),
                    version: None,
                    source: None,
                    memory_bytes: None,
                });
            }

            let discovery =
                discover_pack_manifests(args.settings.config_dir.as_deref(), workspace.as_deref());
            for discovered in discovery.packs {
                let pack = discovered.manifest;
                let explicit = plugins_cfg.explicit_enabled(&pack.id);
                // Security invariant: externally discovered/imported Layer 0
                // packs and actions default to disabled until opted in.
                let enabled = explicit.unwrap_or(false);
                let mem = if enabled {
                    pack.estimated_memory_bytes()
                } else {
                    0
                };
                entries.push(PluginEntryOut {
                    id: pack.id,
                    layer: "layer0-pack".to_owned(),
                    category: "pack".to_owned(),
                    enabled,
                    explicit,
                    description: pack.description,
                    version: Some(pack.version),
                    source: Some(discovered.source.slug().to_owned()),
                    memory_bytes: Some(mem),
                });
            }

            let external = discover_external_plugins(
                args.settings.config_dir.as_deref(),
                workspace.as_deref(),
            );
            for item in external.plugins {
                let manifest = item.manifest;
                let explicit = plugins_cfg.explicit_enabled(&manifest.id);
                // Security invariant: externally discovered plugins default to
                // disabled and dormant (0 B VM memory) until opted in and invoked.
                let enabled = explicit.unwrap_or(false);
                entries.push(PluginEntryOut {
                    id: manifest.id,
                    layer: format!("layer{}-external", manifest.layer),
                    category: manifest.backend,
                    enabled,
                    explicit,
                    description: manifest.description,
                    version: Some(manifest.version),
                    source: Some(item.source.slug().to_owned()),
                    memory_bytes: Some(0),
                });
            }

            if args.settings.json {
                let payload = json!({
                    "config_path": store.path().map(|p| p.display().to_string()),
                    "plugins": entries,
                });
                write_json_pretty(output, &payload)?;
            } else {
                for entry in &entries {
                    let state = if entry.enabled {
                        "enabled "
                    } else {
                        "disabled"
                    };
                    write_line(
                        output,
                        &format!(
                            "{state}  {:<15} {:<28} {}",
                            entry.layer, entry.id, entry.description
                        ),
                    )?;
                }
            }
            Ok(Outcome::Success)
        }
        PluginsAction::Enable { id } => set_plugin_toggle(
            &mut store,
            id,
            true,
            args.settings.ipc_dir.as_deref(),
            args.settings.json,
            args.settings.dry_run,
            output,
        ),
        PluginsAction::Disable { id } => set_plugin_toggle(
            &mut store,
            id,
            false,
            args.settings.ipc_dir.as_deref(),
            args.settings.json,
            args.settings.dry_run,
            output,
        ),
    }
}

fn set_plugin_toggle(
    store: &mut SettingsStore,
    id: &str,
    enabled: bool,
    ipc_dir: Option<&Path>,
    as_json: bool,
    dry_run: bool,
    output: &mut dyn Write,
) -> Result<Outcome, CliError> {
    let trimmed = id.trim();
    if trimmed.is_empty()
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.chars().any(char::is_control)
    {
        return Err(CliError::Usage(format!("invalid plugin id '{id}'")));
    }
    let previous_explicit = store.settings().plugins.explicit_enabled(trimmed);
    let previous_enabled = previous_explicit.unwrap_or_else(|| default_enabled_for_plugin(trimmed));
    let mut next = store.settings().clone();
    next.plugins.set_enabled(trimmed, enabled);
    let encoded = next
        .to_toml()
        .map_err(|err| CliError::Usage(err.to_string()))?;
    let (saved, live_reloaded) = if dry_run {
        (false, false)
    } else {
        let _ = store
            .save(next)
            .map_err(|err| CliError::Usage(err.to_string()))?;
        (true, notify_settings_reloaded(ipc_dir, &encoded))
    };
    if as_json {
        write_json_pretty(
            output,
            &json!({
                "id": trimmed,
                "previous_enabled": previous_enabled,
                "previous_explicit": previous_explicit,
                "enabled": enabled,
                "changed": previous_enabled != enabled,
                "dry_run": dry_run,
                "saved": saved,
                "config_path": store.path().map(|p| p.display().to_string()),
                "live_reloaded": live_reloaded,
            }),
        )?;
    } else if dry_run {
        let action = if enabled { "enable" } else { "disable" };
        let current = if previous_enabled {
            "enabled"
        } else {
            "disabled"
        };
        write_line(
            output,
            &format!("would {action} plugin {trimmed} (currently {current})"),
        )?;
    } else {
        let verb = if enabled { "enabled" } else { "disabled" };
        write_line(output, &format!("plugin {trimmed}: {verb}"))?;
    }
    Ok(Outcome::Success)
}
