#![allow(clippy::unwrap_used)]

use pica_settings::PluginSettings;

use super::*;
use crate::plugin_host::{PluginMetrics, PluginRuntimeStatus};
use crate::plugin_security::{
    ManifestPermissionRequest, PluginApprovalRecord, PluginApprovalStore,
};

#[test]
fn doctor_reports_official_packs_external_trust_and_circuit_breaker() {
    let cfg = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();

    let plug_dir = ws.path().join(".pica-plugins/http-helper");
    std::fs::create_dir_all(&plug_dir).unwrap();
    std::fs::write(
        plug_dir.join("plugin.toml"),
        r#"
id = "ext.doctor.http"
name = "HTTP Helper"
version = "0.2.0"
layer = 1
permissions = ["doc.read", "net.http"]
slots = ["sidebar.panel", "command.palette"]
allowed_domains = ["api.example.com"]
"#,
    )
    .unwrap();
    std::fs::write(plug_dir.join("init.js"), "export function render() {}\n").unwrap();

    let mut settings = PluginSettings::default();
    settings.set_enabled("ext.doctor.http", true);
    let mut approvals = PluginApprovalStore::in_memory();

    // 1. Before approval: Warning + NeedsApproval.
    let report = run_plugin_doctor(
        &settings,
        Some(cfg.path()),
        Some(ws.path()),
        &approvals,
        &LiveRuntimeSnapshot::default(),
        crate::i18n::ENGLISH,
    );
    assert_eq!(report.summary.discovery_issues, 0);
    let ext = report
        .plugins
        .iter()
        .find(|p| p.id == "ext.doctor.http")
        .unwrap();
    assert_eq!(ext.trust_status, DoctorTrustStatus::NeedsApproval);
    assert_eq!(ext.health, DoctorHealth::Warning);
    assert_eq!(ext.risk, CapabilityRisk::High);
    assert!(ext.contributions.contains(&ContributionKind::UiPanel));
    assert!(ext.contributions.contains(&ContributionKind::Command));
    assert_eq!(ext.capabilities.len(), 2);
    assert!(ext.capabilities.iter().all(|c| !c.summary.is_empty()));

    // 2. After approving exact hash: Healthy + Approved.
    let hash = ext.content_hash.clone().unwrap();
    let req = ManifestPermissionRequest {
        permissions: vec!["doc.read".to_owned(), "net.http".to_owned()],
        allowed_domains: vec!["api.example.com".to_owned()],
        ..ManifestPermissionRequest::default()
    };
    approvals
        .record_approval(PluginApprovalRecord::from_request(
            "ext.doctor.http",
            &hash,
            &req,
            1,
        ))
        .unwrap();
    let report_ok = run_plugin_doctor(
        &settings,
        Some(cfg.path()),
        Some(ws.path()),
        &approvals,
        &LiveRuntimeSnapshot::default(),
        crate::i18n::SIMPLIFIED_CHINESE,
    );
    let ext_ok = report_ok
        .plugins
        .iter()
        .find(|p| p.id == "ext.doctor.http")
        .unwrap();
    assert_eq!(ext_ok.trust_status, DoctorTrustStatus::Approved);
    assert_eq!(ext_ok.health, DoctorHealth::Healthy);

    // 3. When live circuit breaker pauses the plugin: Error + circuit_breaker_tripped.
    let mut live = LiveRuntimeSnapshot::default();
    live.metrics.insert(
        "ext.doctor.http".to_owned(),
        PluginMetrics {
            load_ms: 1.0,
            call_count: 3,
            avg_call_ms: 50.0,
            p95_call_ms: 55.0,
            max_call_ms: 60.0,
            slow_call_count: 0,
            memory_bytes: 0,
            memory_limit_bytes: 4 * 1024 * 1024,
            timeout_count: 3,
            failure_count: 0,
            consecutive_failures: 3,
            status: PluginRuntimeStatus::Paused {
                reason: "3 consecutive timeouts".to_owned(),
            },
        },
    );
    let report_paused = run_plugin_doctor(
        &settings,
        Some(cfg.path()),
        Some(ws.path()),
        &approvals,
        &live,
        crate::i18n::ENGLISH,
    );
    let ext_paused = report_paused
        .plugins
        .iter()
        .find(|p| p.id == "ext.doctor.http")
        .unwrap();
    assert!(ext_paused.circuit_breaker_tripped);
    assert_eq!(ext_paused.health, DoctorHealth::Error);
}
