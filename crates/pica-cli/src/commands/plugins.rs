//! `pica plugins`: inspect and toggle official built-in plugins, Layer 0
//! declarative TOML packs/actions, and external Layer 1/2 plugins (`plugin.toml`)
//! from the CLI, consuming the single canonical catalog and discovery engines in
//! `pica-settings`.

use std::io::Write;
use std::path::Path;

use pica_settings::{
    OFFICIAL_PLUGINS, SettingsStore, default_enabled_for_plugin, discover_external_plugins,
    discover_pack_manifests, user_data_dir,
};
use pica_workbench::plugin_doctor::{
    DoctorHealth, LiveRuntimeSnapshot, PluginDoctorEntry, run_plugin_doctor,
};
use pica_workbench::plugin_security::PluginApprovalStore;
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
        PluginsAction::Doctor { workspace } => run_doctor(
            &store,
            args.settings.config_dir.as_deref(),
            workspace.as_deref(),
            args.settings.json,
            output,
        ),
    }
}

#[derive(Serialize)]
struct DoctorCapabilityOut {
    permission_id: String,
    summary: String,
    risk: &'static str,
    known: bool,
}

#[derive(Serialize)]
struct DoctorCheckOut {
    check: &'static str,
    severity: &'static str,
    message: String,
}

#[derive(Serialize)]
struct DoctorPluginOut {
    id: String,
    name: String,
    layer: String,
    category: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    enabled: bool,
    contributions: Vec<&'static str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    capabilities: Vec<DoctorCapabilityOut>,
    risk: &'static str,
    trust_status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    content_hash: Option<String>,
    health: &'static str,
    circuit_breaker_tripped: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    avg_call_ms: Option<f64>,
    memory_bytes: usize,
    checks: Vec<DoctorCheckOut>,
}

#[derive(Serialize)]
struct DoctorIssueOut {
    layer: &'static str,
    source: &'static str,
    path: String,
    reason: String,
}

fn entry_to_json(entry: &PluginDoctorEntry) -> DoctorPluginOut {
    DoctorPluginOut {
        id: entry.id.clone(),
        name: entry.name.clone(),
        layer: entry.layer.clone(),
        category: entry.category.clone(),
        version: entry.version.clone(),
        source: entry.source.clone(),
        enabled: entry.enabled,
        contributions: entry.contributions.iter().map(|c| c.slug()).collect(),
        capabilities: entry
            .capabilities
            .iter()
            .map(|cap| DoctorCapabilityOut {
                permission_id: cap.permission_id.clone(),
                summary: cap.summary.clone(),
                risk: cap.risk.slug(),
                known: cap.known,
            })
            .collect(),
        risk: entry.risk.slug(),
        trust_status: entry.trust_status.slug(),
        content_hash: entry.content_hash.clone(),
        health: entry.health.slug(),
        circuit_breaker_tripped: entry.circuit_breaker_tripped,
        last_error: entry.last_error.clone(),
        avg_call_ms: entry.avg_call_ms,
        memory_bytes: entry.memory_bytes,
        checks: entry
            .checks
            .iter()
            .map(|c| DoctorCheckOut {
                check: c.check,
                severity: c.severity.slug(),
                message: c.message.clone(),
            })
            .collect(),
    }
}

fn run_doctor(
    store: &SettingsStore,
    config_dir: Option<&Path>,
    workspace: Option<&Path>,
    as_json: bool,
    output: &mut dyn Write,
) -> Result<Outcome, CliError> {
    let approval_path = config_dir.map_or_else(
        || user_data_dir().join("plugin-approvals.json"),
        |dir| dir.join("plugin-approvals.json"),
    );
    let (approvals, approval_store_error) = match PluginApprovalStore::load(&approval_path) {
        Ok(loaded) => (loaded, None),
        Err(err) => (PluginApprovalStore::in_memory(), Some(err.to_string())),
    };
    let live = LiveRuntimeSnapshot {
        probe_external_runtimes: true,
        ..LiveRuntimeSnapshot::default()
    };
    let report = run_plugin_doctor(
        &store.settings().plugins,
        config_dir,
        workspace,
        &approvals,
        &live,
        pica_workbench::i18n::ENGLISH,
    );

    if as_json {
        let plugins_out: Vec<DoctorPluginOut> = report.plugins.iter().map(entry_to_json).collect();
        let issues_out: Vec<DoctorIssueOut> = report
            .discovery_issues
            .iter()
            .map(|i| DoctorIssueOut {
                layer: i.layer,
                source: i.source,
                path: i.path.clone(),
                reason: i.reason.clone(),
            })
            .collect();
        let payload = json!({
            "config_path": store.path().map(|p| p.display().to_string()),
            "approval_store_path": approval_path.display().to_string(),
            "approval_store_error": approval_store_error,
            "summary": {
                "total": report.summary.total,
                "enabled": report.summary.enabled,
                "healthy": report.summary.healthy,
                "disabled": report.summary.disabled,
                "warnings": report.summary.warnings,
                "errors": report.summary.errors,
                "discovery_issues": report.summary.discovery_issues,
            },
            "plugins": plugins_out,
            "discovery_issues": issues_out,
        });
        write_json_pretty(output, &payload)?;
    } else {
        write_line(
            output,
            &format!(
                "plugins doctor: {} total ({} enabled, {} healthy, {} warning, {} error, {} discovery issues)",
                report.summary.total,
                report.summary.enabled,
                report.summary.healthy,
                report.summary.warnings,
                report.summary.errors,
                report.summary.discovery_issues,
            ),
        )?;
        if let Some(err) = approval_store_error {
            write_line(output, &format!("warning  approval-store  {err}"))?;
        }
        for p in &report.plugins {
            let contribs = p
                .contributions
                .iter()
                .map(|c| c.slug())
                .collect::<Vec<_>>()
                .join(",");
            write_line(
                output,
                &format!(
                    "{:<8} {:<15} {:<26} [{}] trust={}",
                    p.health.slug(),
                    p.layer,
                    p.id,
                    contribs,
                    p.trust_status.slug(),
                ),
            )?;
            for check in &p.checks {
                if matches!(check.severity, DoctorHealth::Warning | DoctorHealth::Error) {
                    write_line(
                        output,
                        &format!("         {}: {}", check.check, check.message),
                    )?;
                }
            }
        }
        for issue in &report.discovery_issues {
            write_line(
                output,
                &format!(
                    "error    {:<15} {} ({})",
                    issue.layer, issue.path, issue.reason
                ),
            )?;
        }
    }
    Ok(Outcome::Success)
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use crate::cli::{PluginsAction, PluginsArgs, SettingsCommandArgs};
    use crate::commands::Outcome;

    #[test]
    fn plugins_doctor_json_matches_workbench_single_source_report() {
        let cfg = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();

        let plug_dir = ws.path().join(".pica-plugins/sample-panel");
        std::fs::create_dir_all(&plug_dir).unwrap();
        std::fs::write(
            plug_dir.join("plugin.toml"),
            r#"
id = "ext.cli.doctor"
name = "CLI Doctor Sample"
version = "0.1.0"
layer = 1
permissions = ["doc.read", "net.http"]
slots = ["sidebar.panel"]
allowed_domains = ["api.example.com"]
"#,
        )
        .unwrap();
        std::fs::write(plug_dir.join("init.js"), "export function render() {}\n").unwrap();

        // Enable the plugin via `pica plugins enable`.
        let mut out_enable = Vec::new();
        let enable_args = PluginsArgs {
            settings: SettingsCommandArgs {
                json: true,
                dry_run: false,
                config_dir: Some(cfg.path().to_path_buf()),
                ipc_dir: None,
            },
            action: PluginsAction::Enable {
                id: "ext.cli.doctor".to_owned(),
            },
        };
        assert_eq!(
            super::run(&enable_args, &mut out_enable).unwrap(),
            Outcome::Success
        );

        // Run `pica plugins doctor --json --workspace <ws>`.
        let mut out_doc = Vec::new();
        let doctor_args = PluginsArgs {
            settings: SettingsCommandArgs {
                json: true,
                dry_run: false,
                config_dir: Some(cfg.path().to_path_buf()),
                ipc_dir: None,
            },
            action: PluginsAction::Doctor {
                workspace: Some(ws.path().to_path_buf()),
            },
        };
        assert_eq!(
            super::run(&doctor_args, &mut out_doc).unwrap(),
            Outcome::Success
        );
        let parsed: serde_json::Value = serde_json::from_slice(&out_doc).unwrap();
        let plugins = parsed["plugins"].as_array().unwrap();
        let ext = plugins
            .iter()
            .find(|p| p["id"] == "ext.cli.doctor")
            .expect("external plugin present in doctor JSON");
        assert_eq!(ext["enabled"], true);
        assert_eq!(ext["health"], "warning");
        assert_eq!(ext["trust_status"], "needs_approval");
        assert_eq!(ext["risk"], "high");
        assert!(
            ext["contributions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == "ui_panel")
        );
        assert_eq!(ext["capabilities"].as_array().unwrap().len(), 2);
    }
}
