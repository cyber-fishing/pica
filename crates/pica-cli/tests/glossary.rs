//! Integration tests for `pica glossary` (list, search, lookup, add, check)
//! and `pica export --glossary-mode plain|footnotes|appendix`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{run, s, workspace};
use pica_cli::Outcome;
use serde_json::Value;

#[test]
fn glossary_add_list_search_lookup_and_check_end_to_end() {
    let ws = workspace(&[
        (
            ".pica-glossary.md",
            b"*[CST]: Concrete Syntax Tree (legacy workspace term)\n",
        ),
        (
            "daily/2026-12-11.md",
            "\
# AI 日报

今日重点关注 [[term:KV Cache]] 与 [[term:KV Cache|键值缓存]]，以及 [[term:Speculative Decoding]] 和 [[term:CST]]。

代码 `[[term:NotCheckedInCode]]` 与公式 $[[term:NotCheckedInMath]]$ 应被忽略。

*[Speculative Decoding]: 用小草稿模型加速大语言模型自回归解码。
"
            .as_bytes(),
        ),
    ]);

    // 1. Dry-run add previews without writing disk.
    let dry = run(&[
        "glossary",
        "add",
        "--workspace",
        s(ws.path()),
        "--term",
        "KV Cache",
        "--summary",
        "在自回归推理中缓存历史注意力键值对以加速解码。",
        "--aliases",
        "键值缓存,Key-Value Cache",
        "--tags",
        "llm,inference",
        "--source",
        "daily/2026-12-11.md",
        "--body",
        "长上下文下 KV Cache 占用显著显存。",
        "--dry-run",
        "--json",
    ]);
    assert_eq!(dry.result.unwrap(), Outcome::Success);
    let dry_json: Value = serde_json::from_str(&dry.stdout).unwrap();
    assert_eq!(dry_json["dry_run"], true);
    assert_eq!(dry_json["created"], true);
    assert!(!ws.path().join(".pica-glossary").exists());

    // 2. Real add creates `.pica-glossary/kv-cache.md`.
    let add = run(&[
        "glossary",
        "add",
        "--workspace",
        s(ws.path()),
        "--term",
        "KV Cache",
        "--summary",
        "在自回归推理中缓存历史注意力键值对以加速解码。",
        "--aliases",
        "键值缓存,Key-Value Cache",
        "--tags",
        "llm,inference",
        "--source",
        "daily/2026-12-11.md",
        "--body",
        "长上下文下 KV Cache 占用显著显存。",
        "--json",
    ]);
    assert_eq!(add.result.unwrap(), Outcome::Success);
    assert!(ws.path().join(".pica-glossary/kv-cache.md").is_file());

    // 3. Add a mastered term to verify `--mastered` / `--unmastered` filtering.
    let add_mastered = run(&[
        "glossary",
        "add",
        "--workspace",
        s(ws.path()),
        "--term",
        "Transformer",
        "--summary",
        "Self-attention sequence modeling architecture.",
        "--tags",
        "llm,foundation",
        "--mastered",
        "--json",
    ]);
    assert_eq!(add_mastered.result.unwrap(), Outcome::Success);

    // 4. `glossary list` with `--tag`, `--mastered`, `--unmastered`, `--limit`.
    let list_unmastered = run(&[
        "glossary",
        "list",
        "--workspace",
        s(ws.path()),
        "--unmastered",
        "--json",
    ]);
    assert_eq!(list_unmastered.result.unwrap(), Outcome::Success);
    let unm_json: Value = serde_json::from_str(&list_unmastered.stdout).unwrap();
    assert_eq!(unm_json["count"], 2); // KV Cache + legacy CST

    let list_mastered = run(&[
        "glossary",
        "list",
        "--workspace",
        s(ws.path()),
        "--mastered",
        "--json",
    ]);
    assert_eq!(list_mastered.result.unwrap(), Outcome::Success);
    let mas_json: Value = serde_json::from_str(&list_mastered.stdout).unwrap();
    assert_eq!(mas_json["count"], 1);
    assert_eq!(mas_json["entries"][0]["term"], "Transformer");

    let list_tag = run(&[
        "glossary",
        "list",
        "--workspace",
        s(ws.path()),
        "--tag",
        "inference",
        "--limit",
        "1",
        "--json",
    ]);
    assert_eq!(list_tag.result.unwrap(), Outcome::Success);
    let tag_json: Value = serde_json::from_str(&list_tag.stdout).unwrap();
    assert_eq!(tag_json["count"], 1);
    assert_eq!(tag_json["entries"][0]["term"], "KV Cache");

    // 5. `glossary search` finds by Chinese alias and English summary.
    let search = run(&[
        "glossary",
        "search",
        "键值缓存",
        "--workspace",
        s(ws.path()),
        "--json",
    ]);
    assert_eq!(search.result.unwrap(), Outcome::Success);
    let search_json: Value = serde_json::from_str(&search.stdout).unwrap();
    assert_eq!(search_json["count"], 1);
    assert_eq!(search_json["entries"][0]["term"], "KV Cache");

    // 6. `glossary lookup` resolves canonical term and alias, returning `mastered` flag.
    let lookup_alias = run(&[
        "glossary",
        "lookup",
        "键值缓存",
        "--workspace",
        s(ws.path()),
        "--json",
    ]);
    assert_eq!(lookup_alias.result.unwrap(), Outcome::Success);
    let la_json: Value = serde_json::from_str(&lookup_alias.stdout).unwrap();
    assert_eq!(la_json["found"], true);
    assert_eq!(la_json["mastered"], false);
    assert_eq!(la_json["entry"]["term"], "KV Cache");

    let lookup_mastered = run(&[
        "glossary",
        "lookup",
        "transformer",
        "--workspace",
        s(ws.path()),
        "--json",
    ]);
    assert_eq!(lookup_mastered.result.unwrap(), Outcome::Success);
    let lm_json: Value = serde_json::from_str(&lookup_mastered.stdout).unwrap();
    assert_eq!(lm_json["mastered"], true);

    let lookup_missing = run(&[
        "glossary",
        "lookup",
        "DoesNotExist",
        "--workspace",
        s(ws.path()),
        "--json",
    ]);
    assert_eq!(lookup_missing.result.unwrap(), Outcome::Problems);

    // 7. `glossary check` succeeds when all `[[term:...]]` resolve (vault + legacy + doc).
    let check_ok = run(&[
        "glossary",
        "check",
        "daily/2026-12-11.md",
        "--workspace",
        s(ws.path()),
        "--json",
    ]);
    assert_eq!(check_ok.result.unwrap(), Outcome::Success);
    let ok_json: Value = serde_json::from_str(&check_ok.stdout).unwrap();
    assert_eq!(ok_json["ok"], true);
    assert_eq!(ok_json["total_refs"], 4);
    assert_eq!(ok_json["unresolved_count"], 0);

    // 8. `glossary check` fails with Outcome::Problems and exact line/byte offsets on shell reference.
    std::fs::write(
        ws.path().join("daily/broken.md"),
        "# 残缺日报\n\n这里引用了 [[term:KV Cache]] 以及空壳 [[term:GhostTerm]]。\n",
    )
    .unwrap();
    let check_bad = run(&[
        "glossary",
        "check",
        "daily/broken.md",
        "--workspace",
        s(ws.path()),
        "--json",
    ]);
    assert_eq!(check_bad.result.unwrap(), Outcome::Problems);
    let bad_json: Value = serde_json::from_str(&check_bad.stdout).unwrap();
    assert_eq!(bad_json["ok"], false);
    assert_eq!(bad_json["resolved_count"], 1);
    assert_eq!(bad_json["unresolved_count"], 1);
    assert_eq!(bad_json["unresolved"][0]["term"], "GhostTerm");
    assert_eq!(bad_json["unresolved"][0]["line"], 3);
    assert!(bad_json["unresolved"][0]["byte_start"].as_u64().unwrap() > 0);
}

#[test]
fn cli_export_supports_all_three_glossary_modes() {
    let ws = workspace(&[(
        "brief.md",
        "\
# 日报

我们评估了 [[term:KV Cache|键值缓存]] 的延迟优化。
"
        .as_bytes(),
    )]);
    run(&[
        "glossary",
        "add",
        "--workspace",
        s(ws.path()),
        "--term",
        "KV Cache",
        "--summary",
        "缓存历史注意力键值对以加速自回归解码。",
        "--json",
    ])
    .result
    .unwrap();

    let input = ws.path().join("brief.md");
    for (mode, expected) in [
        ("plain", "我们评估了 键值缓存 的延迟优化。"),
        (
            "footnotes",
            "[^g1]: **KV Cache** — 缓存历史注意力键值对以加速自回归解码。",
        ),
        ("appendix", "## 本篇名词解释"),
    ] {
        let out = ws.path().join(format!("out-{mode}.md"));
        let res = run(&[
            "export",
            s(&input),
            "--to",
            "markdown",
            "-o",
            s(&out),
            "--workspace",
            s(ws.path()),
            "--glossary-mode",
            mode,
        ]);
        assert_eq!(res.result.unwrap(), Outcome::Success);
        let content = std::fs::read_to_string(&out).unwrap();
        assert!(
            content.contains(expected),
            "mode={mode} output missing {expected:?}:\n{content}"
        );
        assert!(
            !content.contains("[[term:"),
            "mode={mode} leaked raw syntax:\n{content}"
        );
    }

    // JSON AST export also respects `--glossary-mode footnotes`.
    let ast = run(&[
        "export",
        s(&input),
        "--to",
        "json",
        "--workspace",
        s(ws.path()),
        "--glossary-mode",
        "footnotes",
    ]);
    assert_eq!(ast.result.unwrap(), Outcome::Success);
    assert!(ast.stdout.contains("\"Note\""), "AST: {}", ast.stdout);
}
