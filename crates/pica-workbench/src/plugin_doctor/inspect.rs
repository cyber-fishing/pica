//! Core inspection runner for [`super::PluginDoctorReport`].

use std::path::Path;

use pica_export::{ExportRuntime, RuntimeStatus};
use pica_settings::{
    ExternalPluginManifest, ExternalPluginSource, OFFICIAL_PLUGINS, PluginSettings,
    discover_external_plugins, discover_pack_manifests,
};

use crate::plugin_host::{PluginHealthSeverity, PluginRuntimeStatus};
use crate::plugin_security::{
    ApprovalReason, ManifestPermissionRequest, PluginApprovalStore, TrustDecision, hash_plugin_dir,
};
use crate::plugins::ids as plugin_ids;
use crate::state_graph::plugin_graph::validate_plugin_manifest_graph;

use super::{
    CapabilityRisk, CapabilitySummary, ContributionKind, DoctorCheckFinding, DoctorDiscoveryIssue,
    DoctorHealth, DoctorSummaryCounts, DoctorTrustStatus, LiveRuntimeSnapshot, PluginDoctorEntry,
    PluginDoctorReport, describe_permission, map_external_contributions,
    map_official_contributions, request_risk_level, translate,
};

/// Runs the canonical single-source plugin doctor inspection.
#[must_use]
pub fn run_plugin_doctor(
    settings: &PluginSettings,
    config_dir: Option<&Path>,
    workspace_root: Option<&Path>,
    approvals: &PluginApprovalStore,
    live: &LiveRuntimeSnapshot,
    locale: &str,
) -> PluginDoctorReport {
    let mut entries = Vec::new();
    let mut discovery_issues = Vec::new();

    let export_status = live.export_runtime_status.clone().or_else(|| {
        live.probe_external_runtimes
            .then(|| ExportRuntime::installed().status())
    });

    // 1. Official bundled plugins (17 canonical entries).
    for desc in OFFICIAL_PLUGINS {
        let enabled = desc.enabled(settings);
        let contributions = map_official_contributions(desc.id, desc.contributions);
        let mut checks = vec![DoctorCheckFinding {
            check: "manifest",
            severity: DoctorHealth::Healthy,
            message: "bundled official catalog descriptor valid".to_owned(),
        }];
        let mut health = if enabled {
            DoctorHealth::Healthy
        } else {
            DoctorHealth::Disabled
        };

        if enabled
            && desc.id == plugin_ids::DOCUMENT_EXPORT
            && let Some(status) = &export_status
        {
            match status {
                RuntimeStatus::Ready(_) => checks.push(DoctorCheckFinding {
                    check: "runtime",
                    severity: DoctorHealth::Healthy,
                    message: "Pandoc/Typst export runtime verified".to_owned(),
                }),
                other => {
                    health = DoctorHealth::Warning;
                    checks.push(DoctorCheckFinding {
                        check: "runtime",
                        severity: DoctorHealth::Warning,
                        message: format!("export runtime unavailable: {other:?}"),
                    });
                }
            }
        }

        entries.push(PluginDoctorEntry {
            id: desc.id.to_owned(),
            name: translate(locale, desc.title_key),
            layer: "official".to_owned(),
            category: desc.category.slug().to_owned(),
            version: None,
            source: None,
            enabled,
            contributions,
            capabilities: Vec::new(),
            risk: CapabilityRisk::Low,
            trust_status: DoctorTrustStatus::NotRequired,
            content_hash: None,
            health,
            circuit_breaker_tripped: false,
            last_error: None,
            avg_call_ms: None,
            memory_bytes: 0,
            checks,
        });
    }

    // 2. Layer 0 declarative TOML packs.
    let packs = discover_pack_manifests(config_dir, workspace_root);
    for issue in packs.issues {
        discovery_issues.push(DoctorDiscoveryIssue {
            layer: "layer0-pack",
            source: "pack",
            path: issue.path.display().to_string(),
            reason: issue.reason,
        });
    }
    for pack in packs.packs {
        let m = &pack.manifest;
        let enabled = settings.explicit_enabled(&m.id).unwrap_or(false);
        let mut contributions = vec![ContributionKind::PackAsset];
        if !m.export_presets.is_empty() {
            contributions.push(ContributionKind::Export);
        }
        if !m.actions.is_empty() {
            contributions.push(ContributionKind::Command);
        }
        let memory_bytes = if enabled {
            m.estimated_memory_bytes()
        } else {
            0
        };
        entries.push(PluginDoctorEntry {
            id: m.id.clone(),
            name: m.name.clone(),
            layer: "layer0-pack".to_owned(),
            category: "pack".to_owned(),
            version: Some(m.version.clone()),
            source: Some(pack.source.slug().to_owned()),
            enabled,
            contributions,
            capabilities: Vec::new(),
            risk: CapabilityRisk::Low,
            trust_status: DoctorTrustStatus::NotRequired,
            content_hash: None,
            health: if enabled {
                DoctorHealth::Healthy
            } else {
                DoctorHealth::Disabled
            },
            circuit_breaker_tripped: false,
            last_error: None,
            avg_call_ms: None,
            memory_bytes,
            checks: vec![DoctorCheckFinding {
                check: "manifest",
                severity: DoctorHealth::Healthy,
                message: format!(
                    "valid TOML pack ({} snippets, {} templates, {} presets)",
                    m.snippets.len(),
                    m.templates.len(),
                    m.export_presets.len()
                ),
            }],
        });
    }

    // 3. External Layer 1/2 plugins (`plugin.toml`).
    let external = discover_external_plugins(config_dir, workspace_root);
    for issue in external.issues {
        discovery_issues.push(DoctorDiscoveryIssue {
            layer: "external-plugin",
            source: issue.source.slug(),
            path: issue.path.display().to_string(),
            reason: issue.reason,
        });
    }
    for item in external.plugins {
        let m = &item.manifest;
        let enabled = settings.explicit_enabled(&m.id).unwrap_or(false);
        entries.push(inspect_external_plugin(
            m,
            item.source,
            &item.root_dir,
            &item.entry_path,
            enabled,
            approvals,
            live,
            locale,
        ));
    }

    let mut summary = DoctorSummaryCounts {
        total: entries.len(),
        discovery_issues: discovery_issues.len(),
        ..DoctorSummaryCounts::default()
    };
    for e in &entries {
        if e.enabled {
            summary.enabled += 1;
        }
        match e.health {
            DoctorHealth::Healthy => summary.healthy += 1,
            DoctorHealth::Disabled => summary.disabled += 1,
            DoctorHealth::Warning => summary.warnings += 1,
            DoctorHealth::Error => summary.errors += 1,
        }
    }

    PluginDoctorReport {
        summary,
        plugins: entries,
        discovery_issues,
    }
}

#[allow(clippy::too_many_arguments)]
fn inspect_external_plugin(
    manifest: &ExternalPluginManifest,
    source: ExternalPluginSource,
    root_dir: &Path,
    entry_path: &Path,
    enabled: bool,
    approvals: &PluginApprovalStore,
    live: &LiveRuntimeSnapshot,
    locale: &str,
) -> PluginDoctorEntry {
    let mut checks = Vec::new();
    let mut worst = if enabled {
        DoctorHealth::Healthy
    } else {
        DoctorHealth::Disabled
    };
    let mut escalate = |sev: DoctorHealth| {
        if !enabled {
            if sev == DoctorHealth::Error {
                worst = DoctorHealth::Error;
            }
            return;
        }
        match (worst, sev) {
            (_, DoctorHealth::Error) => worst = DoctorHealth::Error,
            (DoctorHealth::Healthy | DoctorHealth::Disabled, DoctorHealth::Warning) => {
                worst = DoctorHealth::Warning;
            }
            _ => {}
        }
    };

    if entry_path.is_file() {
        checks.push(DoctorCheckFinding {
            check: "manifest",
            severity: DoctorHealth::Healthy,
            message: format!("manifest valid; entry '{}'", manifest.entry),
        });
    } else {
        escalate(DoctorHealth::Error);
        checks.push(DoctorCheckFinding {
            check: "manifest",
            severity: DoctorHealth::Error,
            message: format!("entry script '{}' missing", manifest.entry),
        });
    }

    if manifest.backend == "psychoscript" {
        checks.push(DoctorCheckFinding {
            check: "runtime",
            severity: DoctorHealth::Healthy,
            message: "psychoscript sandbox runtime available".to_owned(),
        });
    } else {
        escalate(DoctorHealth::Warning);
        checks.push(DoctorCheckFinding {
            check: "runtime",
            severity: DoctorHealth::Warning,
            message: format!("backend '{}' is not active in this build", manifest.backend),
        });
    }

    if manifest.state_graph.is_some() {
        match validate_plugin_manifest_graph(manifest) {
            Ok(_) => checks.push(DoctorCheckFinding {
                check: "state_graph",
                severity: DoctorHealth::Healthy,
                message: "state_graph Tarjan SCC == 1 verified".to_owned(),
            }),
            Err(errs) => {
                let joined = errs
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("; ");
                escalate(DoctorHealth::Error);
                checks.push(DoctorCheckFinding {
                    check: "state_graph",
                    severity: DoctorHealth::Error,
                    message: format!("state_graph invalid: {joined}"),
                });
            }
        }
    }

    let req = ManifestPermissionRequest::from_external_manifest(manifest);
    let risk = request_risk_level(&req);
    let capabilities: Vec<CapabilitySummary> = manifest
        .permissions
        .iter()
        .map(|p| describe_permission(p, locale))
        .collect();
    for cap in &capabilities {
        if !cap.known {
            escalate(DoctorHealth::Error);
            checks.push(DoctorCheckFinding {
                check: "permission",
                severity: DoctorHealth::Error,
                message: format!("unknown contract permission '{}'", cap.permission_id),
            });
        }
    }

    let content_hash = hash_plugin_dir(root_dir).ok();
    let trust_status = if !req.requests_high_risk() {
        DoctorTrustStatus::NotRequired
    } else if let Some(ref hash) = content_hash {
        match approvals.evaluate_trust(&manifest.id, &req, hash) {
            TrustDecision::Allowed => {
                checks.push(DoctorCheckFinding {
                    check: "permission",
                    severity: DoctorHealth::Healthy,
                    message: "high-risk permissions approved for current SHA-256".to_owned(),
                });
                DoctorTrustStatus::Approved
            }
            TrustDecision::NeedsApproval {
                reason: ApprovalReason::ContentHashChanged,
                ..
            } => {
                escalate(DoctorHealth::Warning);
                checks.push(DoctorCheckFinding {
                    check: "permission",
                    severity: DoctorHealth::Warning,
                    message: "bundle SHA-256 changed since prior approval; re-approval required"
                        .to_owned(),
                });
                DoctorTrustStatus::HashChanged
            }
            TrustDecision::NeedsApproval { .. } => {
                escalate(DoctorHealth::Warning);
                checks.push(DoctorCheckFinding {
                    check: "permission",
                    severity: DoctorHealth::Warning,
                    message: "high-risk permissions await user approval".to_owned(),
                });
                DoctorTrustStatus::NeedsApproval
            }
            TrustDecision::Rejected { reason } => {
                escalate(DoctorHealth::Error);
                checks.push(DoctorCheckFinding {
                    check: "permission",
                    severity: DoctorHealth::Error,
                    message: format!("permission request rejected: {reason}"),
                });
                DoctorTrustStatus::Rejected
            }
        }
    } else {
        escalate(DoctorHealth::Error);
        checks.push(DoctorCheckFinding {
            check: "permission",
            severity: DoctorHealth::Error,
            message: "failed computing plugin bundle SHA-256".to_owned(),
        });
        DoctorTrustStatus::Rejected
    };

    let mut circuit_breaker_tripped = false;
    let mut last_error = live.last_errors.get(&manifest.id).cloned();
    let mut avg_call_ms = None;
    let mut memory_bytes = 0usize;
    if let Some(metrics) = live.metrics.get(&manifest.id) {
        memory_bytes = metrics.memory_bytes;
        if metrics.call_count > 0 {
            avg_call_ms = Some(metrics.avg_call_ms);
        }
        if let PluginRuntimeStatus::Paused { reason } = &metrics.status {
            circuit_breaker_tripped = true;
            if last_error.is_none() {
                last_error = Some(reason.clone());
            }
            escalate(DoctorHealth::Error);
            checks.push(DoctorCheckFinding {
                check: "circuit_breaker",
                severity: DoctorHealth::Error,
                message: format!("paused by 3-strike circuit breaker: {reason}"),
            });
        } else if metrics.health() == PluginHealthSeverity::Warning {
            escalate(DoctorHealth::Warning);
            checks.push(DoctorCheckFinding {
                check: "circuit_breaker",
                severity: DoctorHealth::Warning,
                message: format!(
                    "slow calls or timeouts observed (avg {:.1} ms, timeouts {})",
                    metrics.avg_call_ms, metrics.timeout_count
                ),
            });
        } else {
            checks.push(DoctorCheckFinding {
                check: "circuit_breaker",
                severity: DoctorHealth::Healthy,
                message: "circuit breaker closed (0 consecutive failures)".to_owned(),
            });
        }
    } else {
        checks.push(DoctorCheckFinding {
            check: "circuit_breaker",
            severity: DoctorHealth::Healthy,
            message: "dormant · 0 B resident memory".to_owned(),
        });
    }

    if let Some(ref err) = last_error
        && !circuit_breaker_tripped
    {
        escalate(DoctorHealth::Warning);
        checks.push(DoctorCheckFinding {
            check: "runtime",
            severity: DoctorHealth::Warning,
            message: format!("last error: {err}"),
        });
    }

    PluginDoctorEntry {
        id: manifest.id.clone(),
        name: manifest.name.clone(),
        layer: format!("layer{}-external", manifest.layer),
        category: manifest.backend.clone(),
        version: Some(manifest.version.clone()),
        source: Some(source.slug().to_owned()),
        enabled,
        contributions: map_external_contributions(manifest),
        capabilities,
        risk,
        trust_status,
        content_hash,
        health: worst,
        circuit_breaker_tripped,
        last_error,
        avg_call_ms,
        memory_bytes,
        checks,
    }
}
