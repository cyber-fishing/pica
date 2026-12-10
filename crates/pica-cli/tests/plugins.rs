//! CLI plugin listing, toggling, Layer 0 pack discovery, and `[plugins]`
//! gating consistency with desktop `settings.toml`.

#![allow(clippy::unwrap_used)]

mod common;

use std::process::Command;

use common::{run, s, workspace};
use pica_cli::Outcome;
use serde_json::Value;

#[test]
fn plugins_list_reports_official_layer0_packs_and_layer1_samples() {
    let cfg = tempfile::tempdir().unwrap();
    let ws = workspace(&[(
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
    )]);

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

    let official_count = plugins.iter().filter(|p| p["layer"] == "official").count();
    assert_eq!(official_count, 16);

    let pack = plugins
        .iter()
        .find(|p| p["id"] == "pack.cli-warm")
        .expect("discovered Layer 0 pack");
    assert_eq!(pack["layer"], "layer0-pack");
    assert_eq!(pack["enabled"], true);
    assert_eq!(pack["source"], "workspace");
    assert!(pack["memory_bytes"].as_u64().unwrap() > 0);

    assert!(
        plugins
            .iter()
            .any(|p| p["id"] == "pica.sample.callout-card")
    );
    assert!(plugins.iter().any(|p| p["id"] == "pica.sample.doc-stats"));
}

#[test]
fn cli_respects_explicit_plugin_disable_and_re_enable_from_settings_toml() {
    let cfg = tempfile::tempdir().unwrap();
    let ws = workspace(&[("note.md", b"#   Messy Heading\n")]);

    // Disable `formatter` via `pica plugins disable`.
    let disable = run(&[
        "plugins",
        "--config-dir",
        s(cfg.path()),
        "--json",
        "disable",
        "formatter",
    ]);
    assert_eq!(disable.result.unwrap(), Outcome::Success);
    let disabled_json: Value = serde_json::from_str(&disable.stdout).unwrap();
    assert_eq!(disabled_json["id"], "formatter");
    assert_eq!(disabled_json["enabled"], false);

    // Running `pica format` with `PICA_CONFIG_DIR` pointing at that settings.toml
    // must honor `[plugins].formatter = false`.
    let blocked = Command::new(env!("CARGO_BIN_EXE_pica"))
        .env("PICA_CONFIG_DIR", cfg.path())
        .args(["format", "--workspace", s(ws.path()), "note.md"])
        .output()
        .unwrap();
    assert!(!blocked.status.success(), "disabled formatter must fail");
    let stderr = String::from_utf8_lossy(&blocked.stderr);
    assert!(
        stderr.contains("formatter") && stderr.contains("pica plugins enable formatter"),
        "expected actionable plugin error, got: {stderr}"
    );

    // Re-enable `formatter` via `pica plugins enable`.
    let enable = run(&[
        "plugins",
        "--config-dir",
        s(cfg.path()),
        "enable",
        "formatter",
    ]);
    assert_eq!(enable.result.unwrap(), Outcome::Success);

    // Now `pica format` succeeds cleanly.
    let allowed = Command::new(env!("CARGO_BIN_EXE_pica"))
        .env("PICA_CONFIG_DIR", cfg.path())
        .args(["format", "--workspace", s(ws.path()), "note.md"])
        .output()
        .unwrap();
    assert!(
        allowed.status.success(),
        "re-enabled formatter should succeed, stderr: {}",
        String::from_utf8_lossy(&allowed.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&allowed.stdout),
        "# Messy Heading\n"
    );
}
