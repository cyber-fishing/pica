//! Multi-seed randomized CLI contract, sandbox, `--dry-run`, and JSON-envelope
//! simulation walker for `pica-cli`.
//!
//! Exercises `pica_cli::run` in-process across `doc`, `format`, `check`,
//! `search`, `comment`, `glossary`, `clean`, `media`, `backup`, and `call`
//! against a real workspace + outside-workspace canary directory, enforcing:
//! 1. **Strict `--dry-run` Zero-Mutation Oracle**: full recursive byte snapshot
//!    of the workspace MUST be byte-for-byte identical before and after any
//!    `--dry-run` invocation.
//! 2. **JSON Envelope Validity Oracle**: every `Ok(_)` invocation with `--json`
//!    or `--format json` MUST emit valid UTF-8 JSON on stdout.
//! 3. **Workspace Sandbox & Traversal Containment Oracle**: relative traversal
//!    (`../secret.md`), escaping symlinks, escaping `--vault ../outside`, and
//!    non-object `--args-json` with `--dry-run` MUST fail with `Err(CliError)`
//!    (exit code 2) and NEVER leak outside canary bytes or mutate outside files.
//! 4. **Zero-Intrusion Comment Oracle**: `pica comment` operations MUST NEVER
//!    alter a single byte of any `.md` document.
//! 5. **Formatter Idempotence Oracle**: `pica format --check` immediately after
//!    `pica format --write` MUST return `Outcome::Success`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::fs;
use std::io::Cursor;
use std::path::Path;

use clap::Parser as _;
use pica_cli::{Cli, CliError, Outcome};
use serde_json::Value;

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self((seed ^ 0xC110_4C00_2026_0003) ^ env_seed_salt())
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn range(&mut self, upper: usize) -> usize {
        (self.next_u64() as usize) % upper
    }

    fn coin(&mut self) -> bool {
        self.next_u64().is_multiple_of(2)
    }
}

fn snapshot_tree(root: &Path) -> BTreeMap<String, Option<Vec<u8>>> {
    let mut out = BTreeMap::new();
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, Option<Vec<u8>>>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let rel = path
                .strip_prefix(base)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.file_type().is_symlink() {
                out.insert(format!("L:{rel}"), None);
            } else if meta.is_dir() {
                out.insert(format!("D:{rel}"), None);
                walk(base, &path, out);
            } else if meta.is_file() {
                out.insert(format!("F:{rel}"), Some(fs::read(&path).unwrap()));
            }
        }
    }
    walk(root, root, &mut out);
    out
}

fn invoke(argv: &[&str], stdin_bytes: &[u8]) -> (Result<Outcome, CliError>, String) {
    let mut full = Vec::with_capacity(argv.len() + 1);
    full.push("pica");
    full.extend_from_slice(argv);
    let cli = Cli::try_parse_from(&full)
        .unwrap_or_else(|e| panic!("failed to parse CLI argv {full:?}: {e}"));
    let mut input = Cursor::new(stdin_bytes);
    let mut out = Vec::new();
    let res = pica_cli::run(&cli, &mut input, &mut out);
    let stdout = String::from_utf8(out).expect("CLI stdout must be valid UTF-8");
    (res, stdout)
}

#[test]
fn cli_sandbox_escape_and_flag_contract_audit() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("workspace");
    let outside = tmp.path().join("outside");
    let backup_dir = tmp.path().join("backup-repo");
    fs::create_dir_all(ws.join("notes")).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::create_dir_all(&backup_dir).unwrap();

    let canary = "OUTSIDE_CANARY_SECRET_9999 [[term:LeakedTerm]]";
    fs::write(outside.join("secret.md"), canary).unwrap();
    fs::write(
        ws.join("notes/main.md"),
        "# 主笔记 🙂\n\n这里有 [[term:CST]] 与正文。\n\n*[CST]: 具体语法树\n",
    )
    .unwrap();

    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.join("secret.md"), ws.join("notes/escape.md")).unwrap();

    let ws_s = ws.to_str().unwrap();
    let outside_vault = "../outside";

    // PROBE 1: `pica glossary check` MUST reject relative path traversal outside `--workspace`!
    let (res, stdout) = invoke(
        &[
            "glossary",
            "check",
            "../outside/secret.md",
            "--workspace",
            ws_s,
            "--json",
        ],
        b"",
    );
    assert!(
        res.is_err(),
        "glossary check traversed outside --workspace! res={res:?} stdout={stdout}"
    );
    assert!(
        !stdout.contains("LeakedTerm"),
        "glossary check leaked outside canary: {stdout}"
    );

    // PROBE 1b: `pica glossary check` MUST reject escaping symlinks inside `--workspace`!
    #[cfg(unix)]
    {
        let (res, stdout) = invoke(
            &[
                "glossary",
                "check",
                "notes/escape.md",
                "--workspace",
                ws_s,
                "--json",
            ],
            b"",
        );
        assert!(
            res.is_err(),
            "glossary check followed symlink outside --workspace! res={res:?} stdout={stdout}"
        );
        assert!(!stdout.contains("LeakedTerm"));
    }

    // PROBE 2: `pica media --vault ../outside ...` MUST reject escaping vault paths!
    for sub in [
        vec![
            "media",
            "--workspace",
            ws_s,
            "--vault",
            outside_vault,
            "--json",
            "status",
        ],
        vec![
            "media",
            "--workspace",
            ws_s,
            "--vault",
            outside_vault,
            "--json",
            "gc",
            "--dry-run",
        ],
        vec![
            "media",
            "--workspace",
            ws_s,
            "--vault",
            outside_vault,
            "--json",
            "set-url",
            "sha256:0000000000000000000000000000000000000000000000000000000000000000",
            "https://cdn.example.com/a.png",
            "--dry-run",
        ],
    ] {
        let (res, stdout) = invoke(&sub, b"");
        assert!(
            res.is_err(),
            "pica media accepted escaping --vault {outside_vault:?} for {sub:?}: res={res:?} stdout={stdout}"
        );
    }

    // PROBE 3: `pica call --args-json '[]' --dry-run` MUST fail with Usage error
    // instead of silently dropping `--dry-run` on non-object JSON!
    let snap_before = snapshot_tree(&ws);
    for bad_json in ["[]", "\"hello\"", "123", "null"] {
        let (res, stdout) = invoke(
            &[
                "call",
                "doc_create",
                "--headless",
                "--workspace",
                ws_s,
                "--args-json",
                bad_json,
                "--dry-run",
            ],
            b"",
        );
        assert!(
            matches!(res, Err(CliError::Usage(_))),
            "pica call accepted non-object --args-json {bad_json} with --dry-run: res={res:?} stdout={stdout}"
        );
    }
    assert_eq!(snapshot_tree(&ws), snap_before);

    // PROBE 4: `pica doc create` / `pica comment add` / `pica check` / `pica format`
    // MUST reject `../outside/secret.md` traversal and leave outside untouched!
    let outside_before = snapshot_tree(&outside);
    for bad_argv in [
        vec![
            "check",
            "--workspace",
            ws_s,
            "--format",
            "json",
            "../outside/secret.md",
        ],
        vec![
            "format",
            "--workspace",
            ws_s,
            "--check",
            "../outside/secret.md",
        ],
        vec![
            "comment",
            "--workspace",
            ws_s,
            "--json",
            "list",
            "../outside/secret.md",
        ],
        vec![
            "doc",
            "--headless",
            "--workspace",
            ws_s,
            "--json",
            "read",
            "../outside/secret.md",
        ],
    ] {
        let (res, stdout) = invoke(&bad_argv, b"");
        assert!(
            res.is_err(),
            "CLI command allowed traversal {bad_argv:?}: res={res:?} stdout={stdout}"
        );
        assert!(!stdout.contains("OUTSIDE_CANARY_SECRET_9999"));
    }
    assert_eq!(snapshot_tree(&outside), outside_before);
}

#[test]
fn multi_seed_cli_dry_run_json_and_zero_intrusion_walker() {
    for seed in [0x4C01_0001u64, 0x4C01_0002u64] {
        let mut rng = Rng::new(seed);
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        let backup_target = tmp.path().join("backup-target");
        fs::create_dir_all(ws.join("notes")).unwrap();
        fs::create_dir_all(ws.join("empty_dir/nested")).unwrap();
        fs::create_dir_all(&backup_target).unwrap();

        let main_doc = "# 标题 🙂\n\n第一段核心锚点文字   \n\n\n\n- 列表一\n* 列表二\n\n引用 [[term:CST]]。\n\n*[CST]: 具体语法树\n";
        fs::write(ws.join("notes/doc.md"), main_doc).unwrap();
        fs::write(ws.join("notes/pinned.md"), "# 保持不变\n\n不可变字节。\n").unwrap();

        let ws_s = ws.to_str().unwrap().to_owned();
        let backup_s = backup_target.to_str().unwrap().to_owned();
        let mut comment_ids: Vec<String> = Vec::new();
        let mut backup_inited = false;

        for step in 0..35 {
            let dry = rng.coin();
            let before_snap = snapshot_tree(&ws);
            let doc_bytes_before = fs::read(ws.join("notes/doc.md")).unwrap();

            match rng.range(10) {
                0 => {
                    // `pica check --format json`
                    let (res, stdout) =
                        invoke(&["check", "--workspace", &ws_s, "--format", "json"], b"");
                    assert!(
                        res.is_ok(),
                        "seed={seed:#x} step={step}: check failed: {res:?}"
                    );
                    let parsed: Value = serde_json::from_str(&stdout).expect("valid JSON");
                    assert!(parsed.is_array());
                    assert_eq!(snapshot_tree(&ws), before_snap);
                }
                1 => {
                    // `pica search --format json`
                    let query = if rng.coin() { "核心锚点" } else { "列表" };
                    let (res, stdout) = invoke(
                        &["search", query, "--workspace", &ws_s, "--format", "json"],
                        b"",
                    );
                    assert!(
                        res.is_ok(),
                        "seed={seed:#x} step={step}: search failed: {res:?}"
                    );
                    let parsed: Value = serde_json::from_str(&stdout).expect("valid JSON");
                    assert!(parsed["hits"].is_array());
                    assert_eq!(snapshot_tree(&ws), before_snap);
                }
                2 => {
                    // `pica format` dry-run vs write + idempotence Oracle!
                    if dry {
                        let (res, stdout) = invoke(
                            &[
                                "format",
                                "--workspace",
                                &ws_s,
                                "--dry-run",
                                "--json",
                                "notes/doc.md",
                            ],
                            b"",
                        );
                        assert!(res.is_ok(), "format --dry-run failed: {res:?}");
                        let _: Value = serde_json::from_str(&stdout).expect("valid JSON");
                        assert_eq!(
                            snapshot_tree(&ws),
                            before_snap,
                            "seed={seed:#x} step={step}: format --dry-run mutated workspace!"
                        );
                    } else {
                        let (res, stdout) = invoke(
                            &[
                                "format",
                                "--workspace",
                                &ws_s,
                                "--write",
                                "--json",
                                "notes/doc.md",
                            ],
                            b"",
                        );
                        assert!(res.is_ok(), "format --write failed: {res:?}");
                        let _: Value = serde_json::from_str(&stdout).expect("valid JSON");
                        // ORACLE 5: format --check MUST pass immediately after format --write!
                        let (chk, _) = invoke(
                            &["format", "--workspace", &ws_s, "--check", "notes/doc.md"],
                            b"",
                        );
                        assert_eq!(
                            chk.unwrap(),
                            Outcome::Success,
                            "seed={seed:#x} step={step}: format --write was NOT idempotent!"
                        );
                    }
                }
                3 => {
                    // `pica comment add` (dry-run or real) — MUST NEVER alter `.md` bytes!
                    let mut argv = vec![
                        "comment",
                        "--workspace",
                        &ws_s,
                        "--json",
                        "add",
                        "notes/doc.md",
                        "--exact",
                        "第一段核心锚点文字",
                        "--body",
                        "评审意见 🙂",
                    ];
                    if dry {
                        argv.push("--dry-run");
                    }
                    let (res, stdout) = invoke(&argv, b"");
                    assert!(res.is_ok(), "comment add failed: {res:?}");
                    let val: Value = serde_json::from_str(&stdout).expect("valid JSON");
                    if dry {
                        assert_eq!(
                            snapshot_tree(&ws),
                            before_snap,
                            "comment add --dry-run mutated workspace!"
                        );
                    } else if let Some(id) = val["thread"]["id"].as_str() {
                        comment_ids.push(id.to_owned());
                    }
                    assert_eq!(
                        fs::read(ws.join("notes/doc.md")).unwrap(),
                        doc_bytes_before,
                        "pica comment add mutated Markdown bytes!"
                    );
                }
                4 => {
                    // `pica comment reply / resolve / list` — zero-intrusion + dry-run!
                    if let Some(tid) = comment_ids.last().cloned() {
                        let mut argv = vec![
                            "comment",
                            "--workspace",
                            &ws_s,
                            "--json",
                            "reply",
                            "notes/doc.md",
                            "--thread",
                            &tid,
                            "--body",
                            "回复内容",
                        ];
                        if dry {
                            argv.push("--dry-run");
                        }
                        let (res, stdout) = invoke(&argv, b"");
                        assert!(res.is_ok(), "comment reply failed: {res:?}");
                        let _: Value = serde_json::from_str(&stdout).expect("valid JSON");
                        if dry {
                            assert_eq!(snapshot_tree(&ws), before_snap);
                        }
                    } else {
                        let (res, stdout) = invoke(
                            &[
                                "comment",
                                "--workspace",
                                &ws_s,
                                "--json",
                                "list",
                                "notes/doc.md",
                            ],
                            b"",
                        );
                        assert!(res.is_ok(), "comment list failed: {res:?}");
                        let _: Value = serde_json::from_str(&stdout).expect("valid JSON");
                    }
                    assert_eq!(
                        fs::read(ws.join("notes/doc.md")).unwrap(),
                        doc_bytes_before,
                        "pica comment mutated Markdown bytes!"
                    );
                }
                5 => {
                    // `pica glossary add` (dry-run vs real) + `glossary check`
                    let term = format!("Term_{seed:x}_{step}");
                    let mut argv = vec![
                        "glossary",
                        "add",
                        "--workspace",
                        &ws_s,
                        "--term",
                        &term,
                        "--summary",
                        "术语解释 🙂",
                        "--json",
                    ];
                    if dry {
                        argv.push("--dry-run");
                    }
                    let (res, stdout) = invoke(&argv, b"");
                    assert!(res.is_ok(), "glossary add failed: {res:?}");
                    let _: Value = serde_json::from_str(&stdout).expect("valid JSON");
                    if dry {
                        assert_eq!(
                            snapshot_tree(&ws),
                            before_snap,
                            "glossary add --dry-run mutated workspace!"
                        );
                    }
                    let (chk, chk_out) = invoke(
                        &[
                            "glossary",
                            "check",
                            "notes/doc.md",
                            "--workspace",
                            &ws_s,
                            "--json",
                        ],
                        b"",
                    );
                    assert_eq!(chk.unwrap(), Outcome::Success);
                    let _: Value = serde_json::from_str(&chk_out).expect("valid JSON");
                }
                6 => {
                    // `pica clean --dry-run --json`
                    let (res, stdout) =
                        invoke(&["clean", "--workspace", &ws_s, "--dry-run", "--json"], b"");
                    assert!(res.is_ok(), "clean --dry-run failed: {res:?}");
                    let _: Value = serde_json::from_str(&stdout).expect("valid JSON");
                    assert_eq!(
                        snapshot_tree(&ws),
                        before_snap,
                        "clean --dry-run mutated workspace!"
                    );
                }
                7 => {
                    // `pica doc --headless` read / outline / set-frontmatter --dry-run
                    let mut argv = vec![
                        "doc",
                        "--headless",
                        "--workspace",
                        &ws_s,
                        "--json",
                        "set-frontmatter",
                        "notes/doc.md",
                        "--title",
                        "新标题 🙂",
                    ];
                    if dry {
                        argv.push("--dry-run");
                    }
                    let (res, stdout) = invoke(&argv, b"");
                    assert!(res.is_ok(), "doc set-frontmatter failed: {res:?}");
                    let _: Value = serde_json::from_str(&stdout).expect("valid JSON");
                    if dry {
                        assert_eq!(
                            snapshot_tree(&ws),
                            before_snap,
                            "doc set-frontmatter --dry-run mutated workspace!"
                        );
                    }
                }
                8 => {
                    // `pica media status` / `gc --dry-run`
                    let argv = if dry {
                        vec!["media", "--workspace", &ws_s, "--json", "gc", "--dry-run"]
                    } else {
                        vec!["media", "--workspace", &ws_s, "--json", "status"]
                    };
                    let (res, stdout) = invoke(&argv, b"");
                    assert!(res.is_ok(), "media command failed: {res:?}");
                    let _: Value = serde_json::from_str(&stdout).expect("valid JSON");
                    assert_eq!(snapshot_tree(&ws), before_snap);
                }
                _ => {
                    // `pica backup init` / `run` with `--dry-run`
                    if !backup_inited {
                        let mut argv = vec![
                            "backup",
                            "--workspace",
                            &ws_s,
                            "--json",
                            "init",
                            "--backend",
                            "local",
                            "--path",
                            &backup_s,
                        ];
                        if dry {
                            argv.push("--dry-run");
                        }
                        let (res, stdout) = invoke(&argv, b"");
                        assert!(res.is_ok(), "backup init failed: {res:?}");
                        let _: Value = serde_json::from_str(&stdout).expect("valid JSON");
                        if dry {
                            assert_eq!(
                                snapshot_tree(&ws),
                                before_snap,
                                "backup init --dry-run mutated workspace!"
                            );
                        } else {
                            backup_inited = true;
                        }
                    } else {
                        let (res, stdout) = invoke(
                            &["backup", "--workspace", &ws_s, "--dry-run", "--json", "run"],
                            b"",
                        );
                        assert!(res.is_ok(), "backup run --dry-run failed: {res:?}");
                        let _: Value = serde_json::from_str(&stdout).expect("valid JSON");
                        assert_eq!(
                            snapshot_tree(&ws),
                            before_snap,
                            "backup run --dry-run mutated workspace!"
                        );
                    }
                }
            }

            // Pinned document MUST NEVER be touched by any step.
            assert_eq!(
                fs::read(ws.join("notes/pinned.md")).unwrap(),
                b"# \xE4\xBF\x9D\xE6\x8C\x81\xE4\xB8\x8D\xE5\x8F\x98\n\n\xE4\xB8\x8D\xE5\x8F\xAF\xE5\x8F\x98\xE5\xAD\x97\xE8\x8A\x82\xE3\x80\x82\n"
            );
        }
    }
}

fn env_seed_salt() -> u64 {
    std::env::var("PICA_SEED")
        .ok()
        .and_then(|s| {
            let t = s.trim();
            t.strip_prefix("0x")
                .or_else(|| t.strip_prefix("0X"))
                .and_then(|h| u64::from_str_radix(h, 16).ok())
                .or_else(|| t.parse::<u64>().ok())
        })
        .unwrap_or(0)
}
