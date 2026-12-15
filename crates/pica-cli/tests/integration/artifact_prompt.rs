//! End-to-end integration tests for `pica prompt` and `pica artifact`.

use std::fs;
use std::io::Cursor;

use clap::Parser;
use pica_cli::{Cli, Outcome, run};
use pica_settings::{PromptTemplate, Settings, SettingsStore};
use serde_json::Value;

fn run_cli(args: &[&str], stdin: &str) -> Result<(Outcome, String), pica_cli::CliError> {
    let mut argv = vec!["pica"];
    argv.extend_from_slice(args);
    let cli =
        Cli::try_parse_from(argv).map_err(|err| pica_cli::CliError::Usage(err.to_string()))?;
    let mut input = Cursor::new(stdin.as_bytes());
    let mut out = Vec::new();
    let outcome = run(&cli, &mut input, &mut out)?;
    let text = String::from_utf8(out).map_err(|err| {
        pica_cli::CliError::io(
            "decoding stdout",
            std::io::Error::new(std::io::ErrorKind::InvalidData, err),
        )
    })?;
    Ok((outcome, text))
}

#[test]
fn prompt_list_and_show_reflect_custom_templates_and_active_plugins() {
    let config_dir = tempfile::tempdir().expect("config dir");
    let ws = tempfile::tempdir().expect("workspace");
    fs::write(
        ws.path().join(".pica-glossary.md"),
        "*[CST]: Concrete Syntax Tree\n",
    )
    .expect("glossary");

    let mut store = SettingsStore::load(config_dir.path().join("settings.toml"));
    let mut settings = Settings::default();
    settings.plugins.set_enabled("math_preview", true);
    settings.plugins.set_enabled("mermaid", true);
    settings.ai_prompts.upsert(PromptTemplate {
        id: "weekly-digest".to_owned(),
        name: "每周精选".to_owned(),
        description: "团队每周技术动态汇编".to_owned(),
        output_dir_template: "05-周报".to_owned(),
        filename_template: "{date}-{slug}.md".to_owned(),
        prompt: "请按工程模块整理本周关键交付，附上指标对比表。".to_owned(),
        required_frontmatter: vec!["title".to_owned(), "date".to_owned()],
        required_headings: vec!["本周亮点".to_owned(), "下周重点".to_owned()],
    });
    store.save(settings).expect("save settings");

    let cfg = config_dir.path().to_str().expect("cfg str");
    let ws_str = ws.path().to_str().expect("ws str");

    let (outcome, list_out) =
        run_cli(&["prompt", "list", "--json", "--config-dir", cfg], "").expect("prompt list");
    assert_eq!(outcome, Outcome::Success);
    let list_json: Value = serde_json::from_str(&list_out).expect("json");
    let templates = list_json["templates"].as_array().expect("templates array");
    assert_eq!(templates.len(), 5);
    assert!(
        templates.iter().any(|t| t["id"] == "weekly-digest"
            && t["target_path_pattern"] == "05-周报/{date}-{slug}.md")
    );

    let (outcome, show_out) = run_cli(
        &[
            "prompt",
            "show",
            "weekly-digest",
            "--workspace",
            ws_str,
            "--json",
            "--config-dir",
            cfg,
        ],
        "",
    )
    .expect("prompt show");
    assert_eq!(outcome, Outcome::Success);
    let show_json: Value = serde_json::from_str(&show_out).expect("show json");
    assert_eq!(show_json["active_features"]["math_preview_plugin"], true);
    assert_eq!(show_json["active_features"]["mermaid_plugin"], true);
    assert_eq!(
        show_json["active_features"]["workspace_glossary_present"],
        true
    );
    let full_prompt = show_json["full_prompt"].as_str().expect("full_prompt");
    assert!(full_prompt.contains("请按工程模块整理本周关键交付"));
    assert!(full_prompt.contains("[!NOTE]"));
    assert!(full_prompt.contains("RaTeX"));
    assert!(full_prompt.contains("```mermaid"));
    assert!(full_prompt.contains("==key takeaway=="));
    assert!(full_prompt.contains(".pica-glossary.md"));
}

#[test]
fn artifact_publish_validates_dry_runs_enforces_policy_and_tracks_revisions_with_diff() {
    let config_dir = tempfile::tempdir().expect("config dir");
    let ws = tempfile::tempdir().expect("workspace");
    let cfg = config_dir.path().to_str().expect("cfg str");
    let ws_str = ws.path().to_str().expect("ws str");

    fs::create_dir_all(ws.path().join(".pica-assets/images")).expect("assets dir");
    fs::write(
        ws.path().join(".pica-assets/images/chart.png"),
        b"png-bytes",
    )
    .expect("chart");

    // 1. Validation failure: missing frontmatter field `tags`, missing heading `待办与行动项`, broken local image.
    let invalid_md = "\
---
title: 2026-12-11 简报
date: 2026-12-11
---

# 2026-12-11 简报

## 今日概览

完成基础联调。

## 核心进展

![broken](images/does-not-exist.png)
";
    let (outcome, err_json_out) = run_cli(
        &[
            "artifact",
            "publish",
            "--template",
            "daily-brief",
            "--id",
            "2026-12-11",
            "--workspace",
            ws_str,
            "--headless",
            "--json",
            "--config-dir",
            cfg,
        ],
        invalid_md,
    )
    .expect("validation returns Outcome::Problems");
    assert_eq!(outcome, Outcome::Problems);
    let err_json: Value = serde_json::from_str(&err_json_out).expect("err json");
    assert_eq!(err_json["ok"], false);
    assert_eq!(err_json["written"], false);
    let issues = err_json["issues"].as_array().expect("issues");
    assert!(issues.iter().any(|i| i["item"] == "tags"));
    assert!(issues.iter().any(|i| i["item"] == "待办与行动项"));
    assert!(
        issues
            .iter()
            .any(|i| i["item"] == "images/does-not-exist.png")
    );
    assert!(
        !ws.path().join("00-日报").exists(),
        "invalid publish must NEVER create partial directories or files"
    );

    // 2. Valid Markdown + --dry-run must validate without writing files or ledger.
    let valid_v1 = "\
---
title: 研发日报
date: 2026-12-11
tags: [daily, pica]
---

# 研发日报

## 今日概览

一切顺利。

## 核心进展

- 完成 Artifact 校验引擎
![chart](../.pica-assets/images/chart.png)

## 待办与行动项

- [ ] 补齐端到端测试
";
    let (outcome, dry_out) = run_cli(
        &[
            "artifact",
            "publish",
            "--template",
            "daily-brief",
            "--id",
            "2026-12-11",
            "--dry-run",
            "--workspace",
            ws_str,
            "--headless",
            "--json",
            "--config-dir",
            cfg,
        ],
        valid_v1,
    )
    .expect("dry run");
    assert_eq!(outcome, Outcome::Success);
    let dry_json: Value = serde_json::from_str(&dry_out).expect("dry json");
    assert_eq!(dry_json["dry_run"], true);
    assert_eq!(dry_json["written"], false);
    assert_eq!(dry_json["path"], "00-日报/2026-12-11-研发日报.md");
    assert!(!ws.path().join("00-日报/2026-12-11-研发日报.md").exists());

    // 3. Respect workspace write policy (`read-only` refuses write; `review-required` queues proposal).
    let ro_err = run_cli(
        &[
            "artifact",
            "publish",
            "--template",
            "daily-brief",
            "--id",
            "2026-12-11",
            "--mode",
            "read-only",
            "--workspace",
            ws_str,
            "--headless",
            "--json",
            "--config-dir",
            cfg,
        ],
        valid_v1,
    )
    .expect_err("read-only must fail");
    assert!(
        ro_err
            .to_string()
            .to_ascii_lowercase()
            .contains("write_forbidden"),
        "{ro_err}"
    );
    assert!(!ws.path().join("00-日报/2026-12-11-研发日报.md").exists());

    let (outcome, review_out) = run_cli(
        &[
            "artifact",
            "publish",
            "--template",
            "daily-brief",
            "--id",
            "2026-12-11",
            "--mode",
            "review-required",
            "--workspace",
            ws_str,
            "--headless",
            "--json",
            "--config-dir",
            cfg,
        ],
        valid_v1,
    )
    .expect("review-required queues proposal");
    assert_eq!(outcome, Outcome::Success);
    let review_json: Value = serde_json::from_str(&review_out).expect("review json");
    assert_eq!(review_json["status"], "pending_review");
    assert!(!ws.path().join("00-日报/2026-12-11-研发日报.md").exists());

    // 4. Publish v1 cleanly via piped stdin (auto-apply default in headless mode).
    let (outcome, pub_v1_out) = run_cli(
        &[
            "artifact",
            "publish",
            "--template",
            "daily-brief",
            "--id",
            "2026-12-11",
            "--workspace",
            ws_str,
            "--headless",
            "--json",
            "--config-dir",
            cfg,
        ],
        valid_v1,
    )
    .expect("publish v1");
    assert_eq!(outcome, Outcome::Success);
    let pub_v1: Value = serde_json::from_str(&pub_v1_out).expect("v1 json");
    assert_eq!(pub_v1["ok"], true);
    assert_eq!(pub_v1["version"], 1);
    assert_eq!(pub_v1["path"], "00-日报/2026-12-11-研发日报.md");
    assert!(ws.path().join("00-日报/2026-12-11-研发日报.md").is_file());

    // 5. Re-publish same `--id` -> bumps to v2 and preserves v1 for `pica artifact diff`.
    let valid_v2 = valid_v1.replace("补齐端到端测试", "端到端测试全部通过");
    let (outcome, pub_v2_out) = run_cli(
        &[
            "artifact",
            "publish",
            "--template",
            "daily-brief",
            "--id",
            "2026-12-11",
            "--workspace",
            ws_str,
            "--headless",
            "--json",
            "--config-dir",
            cfg,
        ],
        &valid_v2,
    )
    .expect("publish v2");
    assert_eq!(outcome, Outcome::Success);
    let pub_v2: Value = serde_json::from_str(&pub_v2_out).expect("v2 json");
    assert_eq!(pub_v2["version"], 2);
    assert_eq!(pub_v2["path"], "00-日报/2026-12-11-研发日报.md");

    // 6. Verify `pica artifact list` and `pica artifact diff`.
    let (outcome, list_out) =
        run_cli(&["artifact", "list", "--workspace", ws_str, "--json"], "").expect("artifact list");
    assert_eq!(outcome, Outcome::Success);
    let list_json: Value = serde_json::from_str(&list_out).expect("list json");
    assert_eq!(list_json["artifacts"].as_array().expect("arr").len(), 1);
    assert_eq!(list_json["artifacts"][0]["id"], "2026-12-11");
    assert_eq!(list_json["artifacts"][0]["version"], 2);

    let (outcome, diff_out) = run_cli(
        &[
            "artifact",
            "diff",
            "2026-12-11",
            "--workspace",
            ws_str,
            "--json",
        ],
        "",
    )
    .expect("artifact diff");
    assert_eq!(outcome, Outcome::Success);
    let diff_json: Value = serde_json::from_str(&diff_out).expect("diff json");
    assert_eq!(diff_json["has_previous"], true);
    assert_eq!(diff_json["from_version"], 1);
    assert_eq!(diff_json["to_version"], 2);
    assert_eq!(diff_json["changed"], true);
    let unified = diff_json["unified_diff"].as_str().expect("unified_diff");
    assert!(unified.contains("-- [ ] 补齐端到端测试"), "{unified}");
    assert!(unified.contains("+- [ ] 端到端测试全部通过"), "{unified}");
}
