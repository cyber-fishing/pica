//! Single-source plugin health diagnostics ("doctor") and human-readable
//! capability summaries shared by Pica desktop UI (`pica-ui`) and CLI
//! (`pica plugins doctor --json`).

mod inspect;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use pica_export::RuntimeStatus;
use pica_settings::ExternalPluginManifest;

use crate::i18n::try_translate;
use crate::plugin_contract::{permission_spec, requires_content_hash_trust};
use crate::plugin_host::PluginMetrics;
use crate::plugin_security::ManifestPermissionRequest;
use crate::plugins::{ContributionPoint, ids as plugin_ids};

pub use self::inspect::run_plugin_doctor;

pub(super) fn translate(locale: &str, key: &str) -> String {
    try_translate(locale, key)
        .or_else(|| try_translate(crate::i18n::ENGLISH, key))
        .unwrap_or_else(|| key.to_owned())
}

/// High-level risk classification for a plugin capability or approval request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CapabilityRisk {
    /// Read-only document or workspace access.
    Low,
    /// Controlled in-editor transactional document edits or UI panels.
    Medium,
    /// Host filesystem, network, process execution, or secret proxy access.
    High,
}

impl CapabilityRisk {
    /// Stable lowercase slug for JSON output.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }

    /// Localized display label key in `locales/ui.yml`.
    #[must_use]
    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Low => "plugins_runtime.risk_low",
            Self::Medium => "plugins_runtime.risk_medium",
            Self::High => "plugins_runtime.risk_high",
        }
    }
}

/// Human-readable description of one declared plugin permission token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapabilitySummary {
    /// Raw contract permission ID (e.g. `"net.http"`).
    pub permission_id: String,
    /// Human-readable localized summary replacing raw token jargon.
    pub summary: String,
    /// Risk tier (`low`, `medium`, `high`).
    pub risk: CapabilityRisk,
    /// Whether this permission is recognized by `plugin-contract.json`.
    pub known: bool,
}

/// Evaluates risk tier for a single contract permission identifier.
#[must_use]
pub fn permission_risk(permission_id: &str) -> CapabilityRisk {
    if requires_content_hash_trust(permission_id) {
        return CapabilityRisk::High;
    }
    match permission_id {
        "doc.write_tx" | "workspace.write" | "ui.panel" | "ui.command" => CapabilityRisk::Medium,
        _ => CapabilityRisk::Low,
    }
}

/// Returns a human-readable localized summary for a contract permission ID.
#[must_use]
pub fn describe_permission(permission_id: &str, locale: &str) -> CapabilitySummary {
    let known = permission_spec(permission_id).is_some();
    let risk = permission_risk(permission_id);
    let key = match permission_id {
        "doc.read" => Some("plugins_runtime.perm_doc_read"),
        "doc.write_tx" => Some("plugins_runtime.perm_doc_write_tx"),
        "workspace.read" => Some("plugins_runtime.perm_workspace_read"),
        "workspace.search" => Some("plugins_runtime.perm_workspace_search"),
        "ui.panel" => Some("plugins_runtime.perm_ui_panel"),
        "ui.command" => Some("plugins_runtime.perm_ui_command"),
        "ui.toast" => Some("plugins_runtime.perm_ui_toast"),
        "kv.storage" => Some("plugins_runtime.perm_kv_storage"),
        "diagnostics.register" => Some("plugins_runtime.perm_diagnostics_register"),
        "fs.read_dir" => Some("plugins_runtime.perm_fs_read_dir"),
        "fs.write_dir" => Some("plugins_runtime.perm_fs_write_dir"),
        "net.http" => Some("plugins_runtime.perm_net_http"),
        "process.exec" => Some("plugins_runtime.perm_process_exec"),
        "secrets.proxy" => Some("plugins_runtime.perm_secrets_proxy"),
        _ => None,
    };
    let summary = key.map_or_else(
        || {
            permission_spec(permission_id).map_or_else(
                || format!("Unknown capability ({permission_id})"),
                |spec| spec.description.to_owned(),
            )
        },
        |k| translate(locale, k),
    );
    CapabilitySummary {
        permission_id: permission_id.to_owned(),
        summary,
        risk,
        known,
    }
}

/// Computes the highest risk tier across a [`ManifestPermissionRequest`].
#[must_use]
pub fn request_risk_level(req: &ManifestPermissionRequest) -> CapabilityRisk {
    if req.requests_high_risk() {
        return CapabilityRisk::High;
    }
    req.permissions
        .iter()
        .map(|p| permission_risk(p))
        .max()
        .unwrap_or(CapabilityRisk::Low)
}

/// Normalized capability contribution category shared across UI and CLI.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ContributionKind {
    /// Markdown lints / document diagnostics rules.
    Diagnostics,
    /// Document formatting engine.
    Formatter,
    /// Document or static-site export / publish pipeline.
    Export,
    /// Native sidebar or workbench UI panel.
    UiPanel,
    /// Custom block or inline syntax renderer.
    SyntaxRenderer,
    /// Command palette / menu actions.
    Command,
    /// Settings section or inline configuration card.
    Settings,
    /// External bridge / sync adapter.
    ExternalAdapter,
    /// Declarative snippets, templates, or presets (Layer 0 pack).
    PackAsset,
}

impl ContributionKind {
    /// Stable lowercase slug for JSON output.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Diagnostics => "diagnostics",
            Self::Formatter => "formatter",
            Self::Export => "export",
            Self::UiPanel => "ui_panel",
            Self::SyntaxRenderer => "syntax_renderer",
            Self::Command => "command",
            Self::Settings => "settings",
            Self::ExternalAdapter => "external_adapter",
            Self::PackAsset => "pack_asset",
        }
    }

    /// Localized display label key in `locales/ui.yml`.
    #[must_use]
    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Diagnostics => "plugins_runtime.contrib_diagnostics",
            Self::Formatter => "plugins_runtime.contrib_formatter",
            Self::Export => "plugins_runtime.contrib_export",
            Self::UiPanel => "plugins_runtime.contrib_panel",
            Self::SyntaxRenderer => "plugins_runtime.contrib_renderer",
            Self::Command => "plugins_runtime.contrib_command",
            Self::Settings => "plugins_runtime.contrib_settings",
            Self::ExternalAdapter => "plugins_runtime.contrib_adapter",
            Self::PackAsset => "plugins_runtime.contrib_pack_asset",
        }
    }
}

/// Overall health verdict of one plugin entry or the entire doctor report.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DoctorHealth {
    /// Enabled and all checks pass.
    Healthy,
    /// Disabled by configuration (0 B runtime cost).
    Disabled,
    /// Enabled but has a non-fatal warning (needs approval, slow calls, missing optional binary).
    Warning,
    /// Broken manifest, circuit-breaker paused, state-graph violation, or missing required runtime.
    Error,
}

impl DoctorHealth {
    /// Stable lowercase slug for JSON output.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Healthy => "healthy",
            Self::Disabled => "disabled",
            Self::Warning => "warning",
            Self::Error => "error",
        }
    }
}

/// Trust / approval status of a plugin's high-risk capabilities.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DoctorTrustStatus {
    /// Plugin requires no high-risk content-hash approval.
    NotRequired,
    /// High-risk capabilities are approved for the current bundle SHA-256.
    Approved,
    /// First-time or expanded high-risk capabilities await user approval.
    NeedsApproval,
    /// Bundle SHA-256 changed after approval; prior high-risk grants are invalidated.
    HashChanged,
    /// Manifest requested an unknown or malformed permission/scope.
    Rejected,
}

impl DoctorTrustStatus {
    /// Stable lowercase slug for JSON output.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::NotRequired => "not_required",
            Self::Approved => "approved",
            Self::NeedsApproval => "needs_approval",
            Self::HashChanged => "hash_changed",
            Self::Rejected => "rejected",
        }
    }

    /// Localized display label key in `locales/ui.yml`.
    #[must_use]
    pub const fn label_key(self) -> &'static str {
        match self {
            Self::NotRequired => "plugins_runtime.trust_not_required",
            Self::Approved => "plugins_runtime.trust_approved",
            Self::NeedsApproval => "plugins_runtime.trust_needs_approval",
            Self::HashChanged => "plugins_runtime.trust_hash_changed",
            Self::Rejected => "plugins_runtime.trust_rejected",
        }
    }
}

/// Optional live desktop runtime snapshot fed into [`run_plugin_doctor`].
#[derive(Clone, Debug, Default)]
pub struct LiveRuntimeSnapshot {
    /// Live metrics keyed by plugin ID (from `PluginHost` / `ExternalPluginRuntime`).
    pub metrics: BTreeMap<String, PluginMetrics>,
    /// Last recorded error string keyed by plugin ID.
    pub last_errors: BTreeMap<String, String>,
    /// Optional cached export runtime check (avoids blocking disk/binary probes in UI `view()`).
    pub export_runtime_status: Option<RuntimeStatus>,
    /// Whether live external tool probes (e.g. Pandoc/Typst check) should run synchronously.
    pub probe_external_runtimes: bool,
}

/// One diagnostic check finding attached to a plugin entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DoctorCheckFinding {
    /// Check category (`manifest`, `runtime`, `permission`, `circuit_breaker`, `state_graph`).
    pub check: &'static str,
    /// Severity (`healthy`, `warning`, `error`).
    pub severity: DoctorHealth,
    /// Concise explanation.
    pub message: String,
}

/// Complete doctor entry for one plugin (official, Layer 0 pack, or external Layer 1/2).
#[derive(Clone, Debug, PartialEq)]
pub struct PluginDoctorEntry {
    /// Stable plugin identifier.
    pub id: String,
    /// Human-readable display name.
    pub name: String,
    /// Architecture tier (`official`, `layer0-pack`, `layer1-external`, `layer2-external`).
    pub layer: String,
    /// Category or backend slug.
    pub category: String,
    /// Optional version string.
    pub version: Option<String>,
    /// Optional discovery source (`user` / `workspace`).
    pub source: Option<String>,
    /// Whether enabled in effective settings.
    pub enabled: bool,
    /// Unified contribution categories exposed by this plugin.
    pub contributions: Vec<ContributionKind>,
    /// Human-readable capability summaries (for external plugins).
    pub capabilities: Vec<CapabilitySummary>,
    /// Highest capability risk tier.
    pub risk: CapabilityRisk,
    /// Permission / trust gate state.
    pub trust_status: DoctorTrustStatus,
    /// Current verified SHA-256 content hash for external bundles, if computed.
    pub content_hash: Option<String>,
    /// Overall health verdict.
    pub health: DoctorHealth,
    /// Whether the 3-strike circuit breaker has paused this plugin.
    pub circuit_breaker_tripped: bool,
    /// Last recorded runtime error, if any.
    pub last_error: Option<String>,
    /// Average invocation latency in ms (when live metrics are available).
    pub avg_call_ms: Option<f64>,
    /// Resident memory bytes (`0` when dormant or disabled).
    pub memory_bytes: usize,
    /// Detailed per-check findings.
    pub checks: Vec<DoctorCheckFinding>,
}

/// Non-fatal discovery error for a malformed manifest/pack directory on disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DoctorDiscoveryIssue {
    /// Layer (`layer0-pack` or `external-plugin`).
    pub layer: &'static str,
    /// Discovery origin (`user`, `workspace`, or `pack`).
    pub source: &'static str,
    /// Path to offending manifest or directory.
    pub path: String,
    /// Failure description.
    pub reason: String,
}

/// Aggregate counts across all inspected plugins.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DoctorSummaryCounts {
    /// Total discovered plugins across all layers.
    pub total: usize,
    /// Number of enabled plugins.
    pub enabled: usize,
    /// Number of healthy enabled plugins.
    pub healthy: usize,
    /// Number of disabled plugins.
    pub disabled: usize,
    /// Number of plugins with warnings.
    pub warnings: usize,
    /// Number of plugins with errors.
    pub errors: usize,
    /// Number of broken manifests/packs that failed discovery.
    pub discovery_issues: usize,
}

/// Complete plugin doctor report shared by CLI and desktop UI.
#[derive(Clone, Debug, PartialEq)]
pub struct PluginDoctorReport {
    /// Aggregate summary counts.
    pub summary: DoctorSummaryCounts,
    /// Per-plugin inspection entries (official -> Layer 0 -> external).
    pub plugins: Vec<PluginDoctorEntry>,
    /// Broken manifest/pack directories rejected during static discovery.
    pub discovery_issues: Vec<DoctorDiscoveryIssue>,
}

/// Maps official plugin ID + [`ContributionPoint`] descriptors onto the unified
/// [`ContributionKind`] capability table.
#[must_use]
pub fn map_official_contributions(
    plugin_id: &str,
    points: &[ContributionPoint],
) -> Vec<ContributionKind> {
    let mut out = Vec::new();
    let mut push_unique = |kind: ContributionKind| {
        if !out.contains(&kind) {
            out.push(kind);
        }
    };
    if plugin_id == plugin_ids::FORMATTER {
        push_unique(ContributionKind::Formatter);
    }
    if matches!(
        plugin_id,
        plugin_ids::DOCUMENT_EXPORT | plugin_ids::SITE_PUBLISHING
    ) {
        push_unique(ContributionKind::Export);
    }
    for point in points {
        match point {
            ContributionPoint::DocumentAnalyzer => push_unique(ContributionKind::Diagnostics),
            ContributionPoint::SidebarPanel => push_unique(ContributionKind::UiPanel),
            ContributionPoint::FencedBlockRenderer => push_unique(ContributionKind::SyntaxRenderer),
            ContributionPoint::CommandPalette | ContributionPoint::Menu => {
                push_unique(ContributionKind::Command);
            }
            ContributionPoint::SettingsSection => push_unique(ContributionKind::Settings),
            ContributionPoint::ExternalAdapter => push_unique(ContributionKind::ExternalAdapter),
        }
    }
    out
}

/// Maps an external plugin manifest's slots, commands, and languages onto
/// [`ContributionKind`] values.
#[must_use]
pub fn map_external_contributions(manifest: &ExternalPluginManifest) -> Vec<ContributionKind> {
    let mut out = Vec::new();
    let mut push_unique = |kind: ContributionKind| {
        if !out.contains(&kind) {
            out.push(kind);
        }
    };
    if manifest.has_panel_slot() {
        push_unique(ContributionKind::UiPanel);
    }
    if !manifest.commands.is_empty() || manifest.slots.iter().any(|s| s == "command.palette") {
        push_unique(ContributionKind::Command);
    }
    if !manifest.fenced_languages.is_empty() {
        push_unique(ContributionKind::SyntaxRenderer);
    }
    if !manifest.diagnostic_rules.is_empty()
        || manifest.slots.iter().any(|s| s.contains("diagnostic"))
    {
        push_unique(ContributionKind::Diagnostics);
    }
    if manifest.slots.iter().any(|s| s.contains("format")) {
        push_unique(ContributionKind::Formatter);
    }
    if manifest.slots.iter().any(|s| s.contains("export")) {
        push_unique(ContributionKind::Export);
    }
    if manifest.layer == 2 {
        push_unique(ContributionKind::ExternalAdapter);
    }
    out
}
