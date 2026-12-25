//! CLI plugin listing, toggling, Layer 0 pack discovery, and `[plugins]`
//! gating consistency with desktop `settings.toml`.

#![allow(clippy::unwrap_used)]

use std::process::Command;

use crate::common::{run, s, workspace};
use pica_cli::Outcome;
use serde_json::Value;

#[test]
fn plugins_list_reports_official_layer0_packs_and_external_plugins() {
    let cfg = tempfile::tempdir().unwrap();
    let ws = workspace(&[
        (
            ".pica-packs/warm/pica-pack.toml",
            br#"
id = "pack.cli-warm"
name = "CLI Warm"
version = "1.0.0"
description = "Sample Layer 0 pack for CLI inspection."
layer = 0
permissions = ["snippets"]

[[snippets]]
trigger = "note"
title = "Note"
body = "> Note\n"
"#,
        ),
        (
            ".pica-plugins/normalizer/plugin.toml",
            br#"
id = "pica.example.heading-normalizer"
name = "Heading Normalizer"
version = "1.0.0"
description = "External PsychoScript heading normalizer plugin."
layer = 1
backend = "psychoscript"
entry = "init.js"
permissions = ["doc.read", "doc.write_tx"]
slots = ["command.palette"]
"#,
        ),
        (
            ".pica-plugins/normalizer/init.js",
            b"module.exports = { runCommand() { return {}; } };\n",
        ),
    ]);

    let list = run(&[
        "plugins",
        "--config-dir",
        s(cfg.path()),
        "--json",
        "list",
        "--workspace",
        s(ws.path()),
    ]);
    assert_eq!(list.result.unwrap(), Outcome::Success);
    let parsed: Value = serde_json::from_str(&list.stdout).unwrap();
    let plugins = parsed["plugins"].as_array().unwrap();

    let official: Vec<&Value> = plugins
        .iter()
        .filter(|p| p["layer"] == "official")
        .collect();
    assert_eq!(official.len(), pica_settings::OFFICIAL_PLUGINS.len());
    assert_eq!(official.len(), 6);
    let gh_manager = official
        .iter()
        .find(|p| p["id"] == "github_manager")
        .expect("github_manager official plugin");
    assert_eq!(gh_manager["enabled"], true);
    for (entry, canonical) in official.iter().zip(pica_settings::OFFICIAL_PLUGINS.iter()) {
        assert_eq!(entry["id"], canonical.id);
        assert_eq!(entry["category"], canonical.category.slug());
        assert_eq!(entry["enabled"], canonical.default_enabled);
        assert_eq!(entry["description"], canonical.cli_description);
    }

    // External workspace packs MUST default to disabled until opted in.
    let pack = plugins
        .iter()
        .find(|p| p["id"] == "pack.cli-warm")
        .expect("discovered Layer 0 pack");
    assert_eq!(pack["layer"], "layer0-pack");
    assert_eq!(pack["enabled"], false);
    assert_eq!(pack["source"], "workspace");
    assert_eq!(pack["memory_bytes"].as_u64().unwrap(), 0);

    // Explicitly enabling the discovered pack activates it and reports non-zero memory.
    let enable_pack = run(&[
        "plugins",
        "--config-dir",
        s(cfg.path()),
        "enable",
        "pack.cli-warm",
    ]);
    assert_eq!(enable_pack.result.unwrap(), Outcome::Success);
    let list_after = run(&[
        "plugins",
        "--config-dir",
        s(cfg.path()),
        "--json",
        "list",
        "--workspace",
        s(ws.path()),
    ]);
    assert_eq!(list_after.result.unwrap(), Outcome::Success);
    let parsed_after: Value = serde_json::from_str(&list_after.stdout).unwrap();
    let enabled_pack = parsed_after["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "pack.cli-warm")
        .expect("enabled Layer 0 pack");
    assert_eq!(enabled_pack["enabled"], true);
    assert!(enabled_pack["memory_bytes"].as_u64().unwrap() > 0);

    // External Layer 1 plugins are discovered statically (dormant 0 B, default disabled).
    let ext = plugins
        .iter()
        .find(|p| p["id"] == "pica.example.heading-normalizer")
        .expect("discovered external plugin");
    assert_eq!(ext["layer"], "layer1-external");
    assert_eq!(ext["category"], "psychoscript");
    assert_eq!(ext["enabled"], false);
    assert_eq!(ext["source"], "workspace");
    assert_eq!(ext["memory_bytes"].as_u64().unwrap(), 0);
    // Removed mock sample plugins must never appear.
    assert!(
        !plugins
            .iter()
            .any(|p| p["id"] == "pica.sample.callout-card" || p["id"] == "pica.sample.doc-stats")
    );
}

#[test]
fn cli_respects_explicit_plugin_disable_and_re_enable_from_settings_toml() {
    let cfg = tempfile::tempdir().unwrap();
    let ws = workspace(&[("note.md", b"#   Messy Heading\n")]);

    // Legacy retired core key `formatter = false` must NOT block built-in `pica format`.
    let disable_legacy = run(&[
        "plugins",
        "--config-dir",
        s(cfg.path()),
        "--json",
        "disable",
        "formatter",
    ]);
    assert_eq!(disable_legacy.result.unwrap(), Outcome::Success);
    let legacy_fmt = Command::new(env!("CARGO_BIN_EXE_pica"))
        .env("PICA_CONFIG_DIR", cfg.path())
        .args(["format", "--workspace", s(ws.path()), "note.md"])
        .output()
        .unwrap();
    assert!(
        legacy_fmt.status.success(),
        "promoted built-in formatter must ignore legacy formatter=false, stderr: {}",
        String::from_utf8_lossy(&legacy_fmt.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&legacy_fmt.stdout),
        "# Messy Heading\n"
    );

    // Disable genuine optional plugin `site_publishing` via `pica plugins disable`.
    let disable = run(&[
        "plugins",
        "--config-dir",
        s(cfg.path()),
        "--json",
        "disable",
        "site_publishing",
    ]);
    assert_eq!(disable.result.unwrap(), Outcome::Success);
    let disabled_json: Value = serde_json::from_str(&disable.stdout).unwrap();
    assert_eq!(disabled_json["id"], "site_publishing");
    assert_eq!(disabled_json["enabled"], false);

    // Running `pica export-site` with `PICA_CONFIG_DIR` pointing at that settings.toml
    // must honor `[plugins].site_publishing = false`.
    let blocked = Command::new(env!("CARGO_BIN_EXE_pica"))
        .env("PICA_CONFIG_DIR", cfg.path())
        .args([
            "export-site",
            "--workspace",
            s(ws.path()),
            "--output",
            s(&ws.path().join("_site")),
        ])
        .output()
        .unwrap();
    assert!(
        !blocked.status.success(),
        "disabled site_publishing must fail"
    );
    let stderr = String::from_utf8_lossy(&blocked.stderr);
    assert!(
        stderr.contains("site_publishing")
            && stderr.contains("pica plugins enable site_publishing"),
        "expected actionable plugin error, got: {stderr}"
    );

    // Re-enable `site_publishing` via `pica plugins enable`.
    let enable = run(&[
        "plugins",
        "--config-dir",
        s(cfg.path()),
        "enable",
        "site_publishing",
    ]);
    assert_eq!(enable.result.unwrap(), Outcome::Success);
}

#[test]
fn plugins_enable_and_disable_dry_run_do_not_mutate_settings_toml() {
    let cfg = tempfile::tempdir().unwrap();
    let settings_path = cfg.path().join("settings.toml");
    assert!(!settings_path.exists());

    // 1. Dry-run enabling an official plugin that defaults to disabled (`feishu`).
    let enable_dry = run(&[
        "plugins",
        "--config-dir",
        s(cfg.path()),
        "enable",
        "feishu",
        "--dry-run",
        "--json",
    ]);
    assert_eq!(enable_dry.result.unwrap(), Outcome::Success);
    let enable_v: Value = serde_json::from_str(&enable_dry.stdout).unwrap();
    assert_eq!(enable_v["id"], "feishu");
    assert_eq!(enable_v["previous_enabled"], false);
    assert_eq!(enable_v["enabled"], true);
    assert_eq!(enable_v["changed"], true);
    assert_eq!(enable_v["dry_run"], true);
    assert_eq!(enable_v["saved"], false);
    assert_eq!(enable_v["live_reloaded"], false);
    assert!(
        !settings_path.exists(),
        "dry-run must never create settings.toml"
    );

    // 2. Dry-run disabling a default-enabled plugin (`backup_sync`).
    let disable_dry = run(&[
        "plugins",
        "--config-dir",
        s(cfg.path()),
        "--dry-run",
        "--json",
        "disable",
        "backup_sync",
    ]);
    assert_eq!(disable_dry.result.unwrap(), Outcome::Success);
    let disable_v: Value = serde_json::from_str(&disable_dry.stdout).unwrap();
    assert_eq!(disable_v["id"], "backup_sync");
    assert_eq!(disable_v["previous_enabled"], true);
    assert_eq!(disable_v["enabled"], false);
    assert_eq!(disable_v["changed"], true);
    assert_eq!(disable_v["dry_run"], true);
    assert_eq!(disable_v["saved"], false);
    assert!(
        !settings_path.exists(),
        "dry-run disable must never write settings.toml"
    );

    // 3. Persist one toggle, then verify dry-run does not modify existing settings.toml bytes.
    let real_enable = run(&[
        "plugins",
        "--config-dir",
        s(cfg.path()),
        "enable",
        "feishu",
        "--json",
    ]);
    assert_eq!(real_enable.result.unwrap(), Outcome::Success);
    let real_v: Value = serde_json::from_str(&real_enable.stdout).unwrap();
    assert_eq!(real_v["dry_run"], false);
    assert_eq!(real_v["saved"], true);
    let saved_bytes = std::fs::read(&settings_path).unwrap();

    let disable_after = run(&[
        "plugins",
        "--config-dir",
        s(cfg.path()),
        "disable",
        "feishu",
        "--dry-run",
        "--json",
    ]);
    assert_eq!(disable_after.result.unwrap(), Outcome::Success);
    let after_v: Value = serde_json::from_str(&disable_after.stdout).unwrap();
    assert_eq!(after_v["previous_enabled"], true);
    assert_eq!(after_v["enabled"], false);
    assert_eq!(after_v["changed"], true);
    assert_eq!(after_v["saved"], false);
    assert_eq!(
        std::fs::read(&settings_path).unwrap(),
        saved_bytes,
        "existing settings.toml must stay byte-identical under --dry-run"
    );
}
