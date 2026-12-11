//! `pica plugins`: inspect and toggle official built-in plugins, Layer 0
//! declarative TOML packs, and Layer 1 reference sandbox plugins from the CLI,
//! keeping `[plugins]` behavior consistent between `pica-cli` and desktop.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

use pica_settings::{
    PACK_MANIFEST_FILE, PackManifest, SettingsStore, ensure_contained_pack_path, user_packs_dir,
    workspace_packs_dir,
};
use serde::Serialize;
use serde_json::json;

use crate::cli::{PluginsAction, PluginsArgs};
use crate::commands::control::notify_settings_reloaded;
use crate::commands::{Outcome, open_settings_store};
use crate::error::CliError;
use crate::output::{write_json_pretty, write_line};

/// Static catalog entry mirroring the 16 official built-in plugins in
/// `pica-workbench::plugins::OFFICIAL_PLUGINS`.
struct BuiltinPluginInfo {
    id: &'static str,
    layer: &'static str,
    category: &'static str,
    description: &'static str,
    default_enabled: bool,
}

const OFFICIAL_PLUGIN_CATALOG: &[BuiltinPluginInfo] = &[
    BuiltinPluginInfo {
        id: "formatter",
        layer: "official",
        category: "writing",
        description: "Lossless CST Markdown document formatter",
        default_enabled: false,
    },
    BuiltinPluginInfo {
        id: "code_highlighting",
        layer: "official",
        category: "writing",
        description: "Background fenced code block syntax highlighting",
        default_enabled: false,
    },
    BuiltinPluginInfo {
        id: "mermaid",
        layer: "official",
        category: "writing",
        description: "Native GPU vector Mermaid diagram renderer",
        default_enabled: false,
    },
    BuiltinPluginInfo {
        id: "math_preview",
        layer: "official",
        category: "writing",
        description: "Inline and block LaTeX math preview (RaTeX)",
        default_enabled: false,
    },
    BuiltinPluginInfo {
        id: "table_operations",
        layer: "official",
        category: "writing",
        description: "2D GFM table row/column and alignment actions",
        default_enabled: false,
    },
    BuiltinPluginInfo {
        id: "markdown_checks",
        layer: "official",
        category: "writing",
        description: "Workspace Markdown diagnostics and quick fixes",
        default_enabled: false,
    },
    BuiltinPluginInfo {
        id: "pdf_reader",
        layer: "official",
        category: "browse",
        description: "Read-only pure-Rust PDF viewer and #page=N links",
        default_enabled: false,
    },
    BuiltinPluginInfo {
        id: "media_preview",
        layer: "official",
        category: "browse",
        description: "Standalone image, audio, and video preview tabs",
        default_enabled: false,
    },
    BuiltinPluginInfo {
        id: "note_media",
        layer: "official",
        category: "browse",
        description: "Note-embedded media import and vault management",
        default_enabled: false,
    },
    BuiltinPluginInfo {
        id: "workspace_tools",
        layer: "official",
        category: "browse",
        description: "Cross-file workspace search, outline, and draft tools",
        default_enabled: false,
    },
    BuiltinPluginInfo {
        id: "document_export",
        layer: "official",
        category: "publishing",
        description: "Single-document Pandoc/Typst and portable Markdown export",
        default_enabled: false,
    },
    BuiltinPluginInfo {
        id: "site_publishing",
        layer: "official",
        category: "publishing",
        description: "Static website export, preview, and Git/GitHub publishing",
        default_enabled: false,
    },
    BuiltinPluginInfo {
        id: "backup_sync",
        layer: "official",
        category: "connections",
        description: "Content-addressed local/S3/WebDAV backup and 3-way sync",
        default_enabled: true,
    },
    BuiltinPluginInfo {
        id: "github",
        layer: "official",
        category: "connections",
        description: "GitHub device sign-in and repository creation",
        default_enabled: false,
    },
    BuiltinPluginInfo {
        id: "feishu",
        layer: "official",
        category: "connections",
        description: "Feishu online Docx bidirectional 3-way sync",
        default_enabled: false,
    },
    BuiltinPluginInfo {
        id: "agent_review",
        layer: "official",
        category: "agents",
        description: "Agent Review Center and edit proposal queue",
        default_enabled: false,
    },
];

const LAYER1_REFERENCE_PLUGINS: &[BuiltinPluginInfo] = &[
    BuiltinPluginInfo {
        id: "pica.sample.callout-card",
        layer: "layer1-sandbox",
        category: "sandbox",
        description: "Custom callout-card / stat-card fenced-block renderer (native Rune UI)",
        default_enabled: true,
    },
    BuiltinPluginInfo {
        id: "pica.sample.doc-stats",
        layer: "layer1-sandbox",
        category: "sandbox",
        description: "Background document word/CJK/reading-time panel with Plugin edit proposals",
        default_enabled: true,
    },
];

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
    let store = SettingsStore::user();
    if store.settings().plugins.explicit_enabled(plugin_id) == Some(false) {
        return Err(CliError::Usage(format!(
            "plugin '{plugin_id}' is disabled in settings.toml; run `pica plugins enable {plugin_id}` to re-enable it"
        )));
    }
    Ok(())
}

fn default_enabled_for(id: &str) -> bool {
    if let Some(item) = OFFICIAL_PLUGIN_CATALOG.iter().find(|p| p.id == id) {
        return item.default_enabled;
    }
    if let Some(item) = LAYER1_REFERENCE_PLUGINS.iter().find(|p| p.id == id) {
        return item.default_enabled;
    }
    true
}

fn discover_layer0_packs(
    config_dir: Option<&Path>,
    workspace: Option<&Path>,
) -> Vec<(PackManifest, &'static str)> {
    let mut by_id: BTreeMap<String, (PackManifest, &'static str)> = BTreeMap::new();
    let user_dir = user_packs_dir(config_dir);
    scan_pack_dir(&user_dir, "user", &mut by_id);
    if let Some(ws) = workspace {
        let ws_dir = workspace_packs_dir(ws);
        scan_pack_dir(&ws_dir, "workspace", &mut by_id);
    }
    by_id.into_values().collect()
}

fn scan_pack_dir(
    root: &Path,
    source: &'static str,
    by_id: &mut BTreeMap<String, (PackManifest, &'static str)>,
) {
    if !root.is_dir() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    let mut candidates = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let manifest_path = path.join(PACK_MANIFEST_FILE);
            if manifest_path.exists() {
                candidates.push(manifest_path);
            }
        } else if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| name == PACK_MANIFEST_FILE || name.ends_with(".pica-pack.toml"))
        {
            candidates.push(path);
        }
    }
    candidates.sort();
    for candidate in candidates.into_iter().take(64) {
        if let Ok(canonical) = ensure_contained_pack_path(root, &candidate)
            && let Ok(manifest) = PackManifest::load_file(&canonical)
        {
            by_id.insert(manifest.id.clone(), (manifest, source));
        }
    }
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

            for item in OFFICIAL_PLUGIN_CATALOG {
                let explicit = plugins_cfg.explicit_enabled(item.id);
                let enabled = explicit.unwrap_or(item.default_enabled);
                entries.push(PluginEntryOut {
                    id: item.id.to_owned(),
                    layer: item.layer.to_owned(),
                    category: item.category.to_owned(),
                    enabled,
                    explicit,
                    description: item.description.to_owned(),
                    version: None,
                    source: None,
                    memory_bytes: None,
                });
            }

            for (pack, source) in
                discover_layer0_packs(args.settings.config_dir.as_deref(), workspace.as_deref())
            {
                let explicit = plugins_cfg.explicit_enabled(&pack.id);
                let enabled = explicit.unwrap_or(true);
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
                    source: Some(source.to_owned()),
                    memory_bytes: Some(mem),
                });
            }

            for item in LAYER1_REFERENCE_PLUGINS {
                let explicit = plugins_cfg.explicit_enabled(item.id);
                let enabled = explicit.unwrap_or(item.default_enabled);
                entries.push(PluginEntryOut {
                    id: item.id.to_owned(),
                    layer: item.layer.to_owned(),
                    category: item.category.to_owned(),
                    enabled,
                    explicit,
                    description: item.description.to_owned(),
                    version: Some("1.0.0".to_owned()),
                    source: Some("builtin".to_owned()),
                    memory_bytes: None,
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
    let previous_enabled = previous_explicit.unwrap_or_else(|| default_enabled_for(trimmed));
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
