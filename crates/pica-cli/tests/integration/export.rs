//! `pica export`: single-file & batch export, `--dry-run` / `--json`,
//! portable shared media, custom syntax + glossary composition, filters,
//! strict link checks, output safety, incremental skips, and fake runtime runs.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

#[cfg(unix)]
use crate::common;

use crate::common::{run, s, workspace};
use pica_cli::{CliError, Outcome};
use serde_json::Value;

fn tiny_png() -> Vec<u8> {
    vec![
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x60,
        0x60, 0x60, 0xF8, 0x0F, 0x00, 0x01, 0x04, 0x01, 0x00, 0x5F, 0xE5, 0xC3, 0x4B, 0x00, 0x00,
        0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ]
}

#[test]
fn json_goes_to_stdout() {
    let dir = workspace(&[("a.md", "# 标题\n\n你好 *world*\n".as_bytes())]);
    let input = dir.path().join("a.md");
    let r = run(&["export", s(&input), "--to", "json"]);
    r.result.unwrap();
    let json: Value = serde_json::from_str(&r.stdout).unwrap();
    assert!(json.get("pandoc-api-version").is_some());
    assert!(!json["blocks"].as_array().unwrap().is_empty());
    assert_eq!(r.stdout.lines().count(), 1);
}

#[test]
fn json_to_a_file_leaves_stdout_empty() {
    let dir = workspace(&[("a.md", b"hi\n")]);
    let input = dir.path().join("a.md");
    let output = dir.path().join("out.json");
    let r = run(&["export", s(&input), "--to", "json", "-o", s(&output)]);
    r.result.unwrap();
    assert_eq!(r.stdout, "");
    let json: Value = serde_json::from_slice(&std::fs::read(output).unwrap()).unwrap();
    assert!(json.get("blocks").is_some());
}

#[test]
fn a_missing_runtime_fails_closed_and_says_to_reinstall() {
    let dir = workspace(&[("a.md", b"hi\n")]);
    let input = dir.path().join("a.md");
    let output = dir.path().join("a.html");
    let r = run(&["export", s(&input), "--to", "html", "-o", s(&output)]);
    let error = r.result.unwrap_err();
    assert!(matches!(error, CliError::Export(_)));
    let message = error.one_line();
    assert!(message.contains("reinstall Pica"), "{message}");
    assert!(!message.contains("PANDOC"), "{message}");
    assert!(!message.contains("--pandoc"), "{message}");
    assert!(!output.exists());
}

#[test]
fn other_formats_need_an_output_path() {
    let dir = workspace(&[("a.md", b"hi\n")]);
    let input = dir.path().join("a.md");
    let r = run(&["export", s(&input), "--to", "docx"]);
    let error = r.result.unwrap_err();
    assert!(error.one_line().contains("--output"), "{error}");
}

#[test]
fn unreadable_input_is_a_runtime_error() {
    let dir = workspace(&[]);
    let input = dir.path().join("none.md");
    let r = run(&["export", s(&input), "--to", "json"]);
    assert!(matches!(r.result.unwrap_err(), CliError::Io { .. }));
}

#[test]
fn single_dry_run_json_reports_runtime_missing_media_and_writes_nothing() {
    let dir = workspace(&[(
        "note.md",
        b"# Hello\n\n![Missing](missing.png)\n[Broken](nope.md)\n",
    )]);
    let input = dir.path().join("note.md");
    let out_pdf = dir.path().join("note.pdf");

    let r = run(&[
        "export",
        s(&input),
        "--to",
        "pdf",
        "-o",
        s(&out_pdf),
        "--dry-run",
        "--json",
    ]);
    assert_eq!(r.result.unwrap(), Outcome::Success);
    assert!(!out_pdf.exists(), "dry-run must never write files");

    let payload: Value = serde_json::from_str(&r.stdout).unwrap();
    assert_eq!(payload["mode"], "single");
    assert_eq!(payload["format"], "pdf");
    assert_eq!(payload["dry_run"], true);
    assert_eq!(payload["runtime"]["required"], true);
    assert_eq!(payload["runtime"]["ready"], false);
    assert_eq!(payload["summary"]["total"], 1);
    let warnings = payload["items"][0]["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 2, "{payload}");

    // Strict mode rejects missing media/broken link during dry-run.
    let strict = run(&[
        "export",
        s(&input),
        "--to",
        "pdf",
        "-o",
        s(&out_pdf),
        "--dry-run",
        "--strict",
    ]);
    assert!(strict.result.is_err());
    assert!(!out_pdf.exists());
}

#[test]
fn single_portable_markdown_composes_custom_syntax_and_glossary_with_json_report() {
    let png = tiny_png();
    let syntax_toml = r#"
[[block]]
id = "card"
name = "Card"
fence_type = "card"
kind = "directive"
export = "titled_section"
"#;
    let dir = workspace(&[
        (".pica-syntax.toml", syntax_toml.as_bytes()),
        ("img/hero.png", &png),
        (
            "article.md",
            b"# Article\n\n*[KV Cache]: Caches attention keys and values.\n\n:::card Summary\nExplains [[term:KV Cache]] with ![Hero](img/hero.png).\n:::\n",
        ),
    ]);
    let out_tmp = tempfile::tempdir().unwrap();
    let bundle_dir = out_tmp.path().join("bundle");

    let r = run(&[
        "export",
        s(&dir.path().join("article.md")),
        "--workspace",
        s(dir.path()),
        "--to",
        "markdown",
        "--portable",
        "--glossary-mode",
        "footnotes",
        "-o",
        s(&bundle_dir),
        "--json",
    ]);
    assert_eq!(r.result.unwrap(), Outcome::Success);
    let payload: Value = serde_json::from_str(&r.stdout).unwrap();
    assert_eq!(payload["mode"], "single");
    assert_eq!(payload["dry_run"], false);
    assert_eq!(payload["summary"]["exported"], 1);
    assert_eq!(payload["summary"]["assets_copied"], 1);

    let exported = std::fs::read_to_string(bundle_dir.join("article.md")).unwrap();
    assert!(
        exported.contains("#### Summary"),
        "custom syntax degraded: {exported}"
    );
    assert!(!exported.contains(":::card"), "{exported}");
    assert!(
        exported.contains("[^g1]: **KV Cache**"),
        "glossary footnotes composed: {exported}"
    );
    assert!(
        exported.contains("![Hero](assets/pica-"),
        "media rewritten: {exported}"
    );
}

#[test]
fn batch_dry_run_and_portable_export_with_filters_shared_assets_and_incremental_skip() {
    let png = tiny_png();
    let ws = workspace(&[
        (".gitignore", b"ignored/\n"),
        ("ignored/nope.md", b"# Ignored\n"),
        ("media/pic.png", &png),
        (
            "docs/draft.md",
            b"---\ndraft: true\ntags: [rust]\n---\n# Draft\n",
        ),
        (
            "docs/guide.md",
            b"---\ntags: [rust]\n---\n# Guide\n\nSee [Deep](sub/deep.md#sec) and ![Pic](../media/pic.png)\n",
        ),
        (
            "docs/sub/deep.md",
            b"# Deep\n\nTagged #rust.\n\n## Sec\n\n![Same](../../media/pic.png)\n",
        ),
        (
            "docs/skip_glob.md",
            b"---\ntags: [rust]\n---\n# Skip Glob\n",
        ),
    ]);
    let out_parent = tempfile::tempdir().unwrap();
    let out_dir = out_parent.path().join("kb-out");

    // 1. `--dry-run --json` writes nothing and reports exact plan schema.
    let dry = run(&[
        "export",
        "--workspace",
        s(ws.path()),
        "--all",
        "--to",
        "markdown",
        "--portable",
        "--shared-assets-dir",
        "shared",
        "--exclude-drafts",
        "--tag",
        "rust",
        "--include",
        "docs/**/*.md",
        "--exclude",
        "**/skip_*",
        "--output-dir",
        s(&out_dir),
        "--dry-run",
        "--json",
    ]);
    assert_eq!(dry.result.unwrap(), Outcome::Success);
    assert!(!out_dir.exists(), "batch dry-run must write nothing");
    let dry_json: Value = serde_json::from_str(&dry.stdout).unwrap();
    assert_eq!(dry_json["mode"], "batch");
    assert_eq!(dry_json["format"], "markdown");
    assert_eq!(dry_json["dry_run"], true);
    assert_eq!(dry_json["summary"]["total"], 2);
    assert_eq!(dry_json["items"][0]["source"], "docs/guide.md");
    assert_eq!(dry_json["items"][1]["source"], "docs/sub/deep.md");

    // 2. Real batch export with `--incremental`.
    let real = run(&[
        "export",
        "--workspace",
        s(ws.path()),
        "--all",
        "--to",
        "markdown",
        "--portable",
        "--shared-assets-dir",
        "shared",
        "--exclude-drafts",
        "--tag",
        "rust",
        "--include",
        "docs/**/*.md",
        "--exclude",
        "**/skip_*",
        "--incremental",
        "--output-dir",
        s(&out_dir),
        "--json",
    ]);
    assert_eq!(real.result.unwrap(), Outcome::Success);
    let real_json: Value = serde_json::from_str(&real.stdout).unwrap();
    assert_eq!(real_json["summary"]["exported"], 2);
    assert_eq!(real_json["summary"]["skipped"], 0);
    assert_eq!(real_json["summary"]["assets_copied"], 1);

    let guide = std::fs::read_to_string(out_dir.join("docs/guide.md")).unwrap();
    let deep = std::fs::read_to_string(out_dir.join("docs/sub/deep.md")).unwrap();
    assert!(guide.contains("![Pic](../shared/pica-"), "{guide}");
    assert!(deep.contains("![Same](../../shared/pica-"), "{deep}");

    // 3. Re-running with `--incremental` skips both unchanged notes!
    let inc = run(&[
        "export",
        "--workspace",
        s(ws.path()),
        "--all",
        "--to",
        "markdown",
        "--portable",
        "--shared-assets-dir",
        "shared",
        "--exclude-drafts",
        "--tag",
        "rust",
        "--include",
        "docs/**/*.md",
        "--exclude",
        "**/skip_*",
        "--incremental",
        "--output-dir",
        s(&out_dir),
        "--json",
    ]);
    assert_eq!(inc.result.unwrap(), Outcome::Success);
    let inc_json: Value = serde_json::from_str(&inc.stdout).unwrap();
    assert_eq!(inc_json["summary"]["exported"], 0);
    assert_eq!(inc_json["summary"]["skipped"], 2);
}

#[test]
fn batch_flat_collision_strict_links_and_output_sandbox_guards() {
    let ws = workspace(&[
        ("a/dup.md", b"# A\nSee [Broken](nope.md)\n"),
        ("b/dup.md", b"# B\n"),
    ]);
    let out_parent = tempfile::tempdir().unwrap();

    // 1. Refuse output inside workspace.
    let inside = ws.path().join("exports");
    let r_inside = run(&[
        "export",
        "--workspace",
        s(ws.path()),
        "--all",
        "--to",
        "markdown",
        "--output-dir",
        s(&inside),
    ]);
    assert!(r_inside.result.is_err());

    // 2. Refuse non-empty unfamiliar directory without `--overwrite`.
    let foreign = out_parent.path().join("foreign");
    std::fs::create_dir_all(&foreign).unwrap();
    std::fs::write(foreign.join("existing.txt"), b"keep").unwrap();
    let r_foreign = run(&[
        "export",
        "--workspace",
        s(ws.path()),
        "--all",
        "--to",
        "markdown",
        "--output-dir",
        s(&foreign),
    ]);
    assert!(r_foreign.result.is_err());

    // 3. `--flat` without `--collision suffix` refuses collision.
    let flat_dir = out_parent.path().join("flat");
    let r_flat_err = run(&[
        "export",
        "--workspace",
        s(ws.path()),
        "--all",
        "--to",
        "markdown",
        "--flat",
        "--output-dir",
        s(&flat_dir),
    ]);
    assert!(r_flat_err.result.is_err());
    assert!(!flat_dir.exists());

    // 4. `--strict` rejects broken link.
    let r_strict = run(&[
        "export",
        "--workspace",
        s(ws.path()),
        "--all",
        "--to",
        "markdown",
        "--flat",
        "--collision",
        "suffix",
        "--strict",
        "--output-dir",
        s(&flat_dir),
    ]);
    assert!(r_strict.result.is_err());
    assert!(!flat_dir.exists());

    // 5. `--flat --collision suffix` succeeds cleanly (without `--strict`).
    let r_flat_ok = run(&[
        "export",
        "--workspace",
        s(ws.path()),
        "--all",
        "--to",
        "markdown",
        "--flat",
        "--collision",
        "suffix",
        "--output-dir",
        s(&flat_dir),
        "--json",
    ]);
    assert_eq!(r_flat_ok.result.unwrap(), Outcome::Success);
    assert!(flat_dir.join("dup.md").is_file());
    assert!(flat_dir.join("dup-2.md").is_file());
}

#[test]
fn batch_utf8_cjk_emoji_crlf_cli_roundtrip() {
    let png = tiny_png();
    let ws = workspace(&[
        ("资源/图标 🚀.png", &png),
        (
            "笔记/中文 笔记 😀.md",
            "# 标题\r\n\r\n![图](../资源/图标%20🚀.png)\r\n".as_bytes(),
        ),
    ]);
    let out_parent = tempfile::tempdir().unwrap();
    let out_dir = out_parent.path().join("输出 📦");

    let r = run(&[
        "export",
        s(&ws.path().join("笔记")),
        "--workspace",
        s(ws.path()),
        "--to",
        "markdown",
        "--portable",
        "--output-dir",
        s(&out_dir),
        "--json",
    ]);
    assert_eq!(r.result.unwrap(), Outcome::Success);
    let payload: Value = serde_json::from_str(&r.stdout).unwrap();
    assert_eq!(payload["summary"]["exported"], 1);
    assert_eq!(payload["summary"]["assets_copied"], 1);
    let content = std::fs::read_to_string(out_dir.join("笔记/中文 笔记 😀.md")).unwrap();
    assert!(content.contains("\r\n"));
    assert!(content.contains("../assets/pica-"), "{content}");
}

#[cfg(unix)]
#[test]
fn batch_pdf_continue_on_error_vs_fail_fast_with_fake_runtime() {
    use pica_export::testing::{FakeRuntime, RECORDER, TYPST_RECORDER};

    // Fake pandoc fails only when writing an output whose name contains `boom`.
    let flaky_pandoc = format!(
        r#"for a in "$@"; do case "$a" in *boom*) echo "boom failed" >&2; exit 7;; esac; done
{RECORDER}"#
    );
    let runtime = FakeRuntime::new(&flaky_pandoc, TYPST_RECORDER).unwrap();
    let installed = common::Installed::new(&runtime);

    let ws = workspace(&[
        ("a_ok.md", b"# A\nSee [C](c_ok.md)\n"),
        ("b_boom.md", b"# Boom\n"),
        ("c_ok.md", b"# C\n"),
    ]);
    let out_parent = tempfile::tempdir().unwrap();

    // 1. Default `--continue-on-error`: exports a_ok.html & c_ok.html, exits 1, emits full JSON report!
    let out_cont = out_parent.path().join("out-cont");
    let res_cont = installed
        .command()
        .args([
            "export",
            "--workspace",
            s(ws.path()),
            "--all",
            "--to",
            "html",
            "--jobs",
            "2",
            "--output-dir",
            s(&out_cont),
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(res_cont.status.code(), Some(1), "{res_cont:?}");
    let json_cont: Value = serde_json::from_slice(&res_cont.stdout).unwrap();
    assert_eq!(json_cont["summary"]["exported"], 2, "{json_cont}");
    assert_eq!(json_cont["summary"]["failed"], 1, "{json_cont}");
    assert!(out_cont.join("a_ok.html").is_file());
    assert!(out_cont.join("c_ok.html").is_file());
    assert!(!out_cont.join("b_boom.html").exists());

    // 2. `--fail-fast`: exits 1 and discards staging (output dir not created!).
    // Use a fresh `Installed` copy because the first fake-pandoc run writes
    // recorder logs (`bin/env.txt`, `bin/args.txt`) inside `export-runtime/bin`.
    let installed_ff = common::Installed::new(&runtime);
    let out_ff = out_parent.path().join("out-ff");
    let res_ff = installed_ff
        .command()
        .args([
            "export",
            "--workspace",
            s(ws.path()),
            "--all",
            "--to",
            "html",
            "--jobs",
            "1",
            "--fail-fast",
            "--output-dir",
            s(&out_ff),
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(res_ff.status.code(), Some(1), "{res_ff:?}");
    let json_ff: Value = serde_json::from_slice(&res_ff.stdout).unwrap();
    assert_eq!(json_ff["summary"]["failed"], 1, "{json_ff}");
    assert!(
        !out_ff.exists(),
        "fail-fast must not publish partial staging"
    );
}
