use super::*;
use pica_settings::{AccentPalette, ThemeSetting};

const PACK_A: &str = r###"
id = "pack.nordic-ink"
name = "Nordic Ink"
version = "1.0.0"
description = "Clean dark editorial theme with snippet and PDF preset."
layer = 0
permissions = ["theme", "styles", "snippets", "templates", "export_presets"]

[theme]
base = "dark"
accent = "cyan"

[theme.styles.h1]
color = "#7FD8F5"
font_scale = 2.0

[[snippets]]
trigger = "adr"
title = "Architecture Decision"
body = "## Context\n\n## Decision\n\n## Consequences\n"

[[templates]]
id = "weekly-review"
title = "Weekly Review"
filename_pattern = "weekly-review.md"
body = "# Weekly Review\n\n- Highlights\n"

[[export_presets]]
id = "clean-pdf"
title = "Clean PDF"
format = "pdf"
theme = "minimal"
standalone = true
toc = false
"###;

#[test]
fn external_packs_default_disabled_and_hot_reload_under_1mb_when_enabled() {
    let cfg = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();

    let user_pack_dir = cfg.path().join("packs/nordic-ink");
    std::fs::create_dir_all(&user_pack_dir).unwrap();
    std::fs::write(user_pack_dir.join(PACK_MANIFEST_FILE), PACK_A).unwrap();

    let ws_pack_dir = ws.path().join(".pica-packs/nordic-ink");
    std::fs::create_dir_all(&ws_pack_dir).unwrap();
    std::fs::write(
        ws_pack_dir.join(PACK_MANIFEST_FILE),
        PACK_A.replace("version = \"1.0.0\"", "version = \"1.1.0\""),
    )
    .unwrap();

    // Also place a malformed pack to ensure strict rejection without breaking valid packs.
    let bad_dir = ws.path().join(".pica-packs/bad-pack");
    std::fs::create_dir_all(&bad_dir).unwrap();
    std::fs::write(
        bad_dir.join(PACK_MANIFEST_FILE),
        "id = \"pack.bad\"\nname = \"Bad\"\nversion = \"1.0.0\"\nlayer = 1\n",
    )
    .unwrap();

    // 1. Default-disabled invariant on fresh discovery.
    let mut registry = PackRegistry::new();
    let report = registry.reload(Some(cfg.path()), Some(ws.path()), &PluginSettings::new());
    assert_eq!(report.loaded, 1);
    assert_eq!(report.rejected.len(), 1);
    assert_eq!(report.total_memory_bytes, 0);
    let pack = registry.pack("pack.nordic-ink").expect("discovered pack");
    assert_eq!(pack.version, "1.1.0", "workspace pack overrides user pack");
    assert_eq!(pack.source, PackSource::Workspace);
    assert!(
        !pack.enabled,
        "externally discovered packs MUST default to disabled"
    );
    assert_eq!(pack.memory_bytes, 0);
    assert!(registry.active_snippets().is_empty());

    // 2. Explicitly enabling hot-loads under 1 MB.
    assert!(registry.set_enabled("pack.nordic-ink", true).unwrap());
    let pack = registry.pack("pack.nordic-ink").expect("enabled pack");
    assert!(pack.enabled);
    assert!(pack.memory_bytes > 0 && pack.memory_bytes < 1024 * 1024);
    assert_eq!(registry.active_snippets().len(), 1);
    assert_eq!(registry.active_templates().len(), 1);
    assert_eq!(registry.active_export_presets().len(), 1);

    // Apply theme overrides immediately.
    let mut settings = Settings::default();
    assert_eq!(registry.apply_active_theme_overrides(&mut settings), 1);
    assert_eq!(settings.appearance.theme, ThemeSetting::Dark);
    assert_eq!(settings.appearance.accent, AccentPalette::Cyan);
    assert_eq!(settings.styles.h1.color.as_deref(), Some("#7FD8F5"));

    // Disabling immediately frees memory and removes active contributions.
    assert!(registry.set_enabled("pack.nordic-ink", false).unwrap());
    assert_eq!(registry.total_memory_bytes(), 0);
    assert!(registry.active_snippets().is_empty());
    assert!(registry.active_templates().is_empty());
    assert!(registry.active_export_presets().is_empty());
}

#[cfg(unix)]
#[test]
fn rejects_symlink_escaping_pack_root() {
    let cfg = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let escaped_file = outside.path().join("pica-pack.toml");
    std::fs::write(&escaped_file, PACK_A).unwrap();

    let pack_dir = cfg.path().join("packs/escaped");
    std::fs::create_dir_all(&pack_dir).unwrap();
    std::os::unix::fs::symlink(&escaped_file, pack_dir.join(PACK_MANIFEST_FILE)).unwrap();

    let mut registry = PackRegistry::new();
    let report = registry.reload(Some(cfg.path()), None, &PluginSettings::new());
    assert_eq!(report.loaded, 0);
    assert_eq!(report.rejected.len(), 1);
    assert!(report.rejected[0].reason.contains("escapes"));
}

#[test]
fn parses_jsonl_progress_lines_and_maps_to_task_actor_progress() {
    let p1 = parse_jsonl_progress_line(r#"{"progress": 0.4, "message": "Indexing notes"}"#)
        .expect("valid progress line");
    assert_eq!(p1.progress, Some(0.4));
    assert_eq!(p1.message.as_deref(), Some("Indexing notes"));
    let task_progress = p1.to_task_progress("pack.tools", "index");
    assert_eq!(
        task_progress,
        Progress::Operation(ActionTaskProgress {
            pack_id: "pack.tools".to_owned(),
            action_id: "index".to_owned(),
            percent: Some(40),
            label: "Indexing notes".to_owned(),
        })
    );
    assert_eq!(
        ActionProgressEvent::task_actor("pack.tools"),
        TaskActor::Agent(Some("pack:pack.tools".to_owned()))
    );

    let p2 = parse_jsonl_progress_line(r#"{"status": "completed"}"#).expect("status line");
    assert_eq!(p2.status.as_deref(), Some("completed"));

    let p3 = parse_jsonl_progress_line(r#"{"done": 3, "total": 10}"#).expect("counted line");
    assert_eq!(
        p3.to_task_progress("pack.tools", "batch"),
        Progress::Count {
            label: "action",
            done: 3,
            total: 10,
        }
    );

    assert!(parse_jsonl_progress_line("plain stdout text").is_none());
    assert!(parse_jsonl_progress_line(r#"{"unrelated": 123}"#).is_none());
}

#[cfg(unix)]
#[test]
fn executes_direct_argv_action_with_nul_paths_and_jsonl_progress() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let helper = dir.path().join("pica-test-action.py");
    std::fs::write(
        &helper,
        r#"#!/usr/bin/env python3
import json, sys
raw = sys.stdin.buffer.read()
parts = [p.decode('utf-8') for p in raw.split(b'\0') if p]
print(json.dumps({"progress": 0.5, "message": f"received {len(parts)} files"}), flush=True)
print(json.dumps({"status": "done", "progress": 1.0}), flush=True)
for idx, p in enumerate(parts):
    print(f"PATH[{idx}]={p}", flush=True)
"#,
    )
    .unwrap();
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();

    let manifest_toml = format!(
        r#"
id = "action.inspect-paths"
name = "Inspect Paths"
version = "1.0.0"
description = "Reads NUL-delimited paths and emits JSONL progress."
argv = ["{}"]
nul_paths = true
jsonl_progress = true
timeout_ms = 5000

[when]
extensions = ["md"]
workspace_mode = "workspace"
"#,
        helper.display()
    );
    let ws = tempfile::tempdir().unwrap();
    let action_dir = ws.path().join(".pica-packs/inspect");
    std::fs::create_dir_all(&action_dir).unwrap();
    std::fs::write(action_dir.join(ACTION_MANIFEST_FILE), &manifest_toml).unwrap();

    let mut registry = PackRegistry::new();
    let report = registry.reload(None, Some(ws.path()), &PluginSettings::new());
    assert_eq!(report.loaded, 1);
    assert!(report.rejected.is_empty());

    // Must fail while disabled!
    let mut req = ActionExecutionRequest::new(ws.path());
    req.paths = vec![
        PathBuf::from("dir with spaces/笔记 文件.md"),
        PathBuf::from("line\nbreak/quote'\"doc.md"),
    ];
    let err = registry
        .execute_pack_action("action.inspect-paths", "inspect-paths", &req, &mut |_| {})
        .unwrap_err();
    assert!(matches!(err, ActionExecutionError::Disabled { .. }));

    // Explicitly enable, then check `[when]` predicate matching and execute!
    assert!(registry.set_enabled("action.inspect-paths", true).unwrap());
    let matching_ctx = ActionContext {
        extension: Some("md".to_owned()),
        workspace_mode: WorkspaceMode::Workspace,
        ..ActionContext::default()
    };
    assert_eq!(registry.matching_actions(&matching_ctx).len(), 1);
    let non_matching_ctx = ActionContext {
        extension: Some("pdf".to_owned()),
        workspace_mode: WorkspaceMode::Workspace,
        ..ActionContext::default()
    };
    assert!(registry.matching_actions(&non_matching_ctx).is_empty());

    let mut streamed = Vec::new();
    let output = registry
        .execute_pack_action("action.inspect-paths", "inspect-paths", &req, &mut |ev| {
            streamed.push(ev.clone());
        })
        .expect("action executes cleanly");
    assert!(output.success());
    assert_eq!(streamed.len(), 2);
    assert_eq!(output.progress_events.len(), 2);
    assert_eq!(streamed[0].progress, Some(0.5));
    assert_eq!(streamed[0].message.as_deref(), Some("received 2 files"));
    assert_eq!(streamed[1].status.as_deref(), Some("done"));

    let stdout_str = String::from_utf8_lossy(&output.stdout);
    assert!(stdout_str.contains("PATH[0]=dir with spaces/笔记 文件.md"));
    assert!(stdout_str.contains("PATH[1]=line\nbreak/quote'\"doc.md"));
}

#[cfg(unix)]
#[test]
fn timeout_and_cancel_kill_entire_process_group_including_grandchildren() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let marker_timeout = dir.path().join("grandchild-survived-timeout");
    let marker_cancel = dir.path().join("grandchild-survived-cancel");

    // Helper script spawns a background grandchild that ignores SIGTERM and
    // would write a marker file after 1.2s if the process group were NOT SIGKILLed.
    let helper = dir.path().join("spawn-stubborn-group.py");
    std::fs::write(
        &helper,
        r#"#!/usr/bin/env python3
import signal, subprocess, sys, time
marker = sys.argv[1]
signal.signal(signal.SIGTERM, signal.SIG_IGN)
child_code = (
    "import pathlib, signal, sys, time; "
    "signal.signal(signal.SIGTERM, signal.SIG_IGN); "
    "time.sleep(1.2); "
    "pathlib.Path(sys.argv[1]).write_text('alive')"
)
subprocess.Popen([sys.executable, "-c", child_code, marker])
time.sleep(30)
"#,
    )
    .unwrap();
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();

    // 1. Timeout kills both parent and SIGTERM-ignoring grandchild via SIGTERM -> grace -> SIGKILL.
    let action_timeout = PackAction {
        id: "hang-timeout".to_owned(),
        title: "Hang Timeout".to_owned(),
        description: None,
        argv: vec![
            helper.display().to_string(),
            marker_timeout.display().to_string(),
        ],
        when: WhenPredicate::default(),
        nul_paths: false,
        jsonl_progress: false,
        timeout_ms: Some(150),
        env: std::collections::BTreeMap::new(),
        enabled: true,
    };
    let mut req = ActionExecutionRequest::new(dir.path());
    req.grace_period = Duration::from_millis(80);
    let err = execute_action(&action_timeout, &req, &mut |_| {}).unwrap_err();
    assert!(
        matches!(err, ActionExecutionError::Timeout { .. }),
        "{err:?}"
    );

    // 2. Cancellation kills both parent and grandchild.
    let action_cancel = PackAction {
        id: "hang-cancel".to_owned(),
        title: "Hang Cancel".to_owned(),
        description: None,
        argv: vec![
            helper.display().to_string(),
            marker_cancel.display().to_string(),
        ],
        when: WhenPredicate::default(),
        nul_paths: false,
        jsonl_progress: false,
        timeout_ms: Some(10_000),
        env: std::collections::BTreeMap::new(),
        enabled: true,
    };
    let mut req_cancel = ActionExecutionRequest::new(dir.path());
    req_cancel.grace_period = Duration::from_millis(80);
    let token = req_cancel.cancel.clone();
    let canceller = thread::spawn(move || {
        thread::sleep(Duration::from_millis(120));
        token.cancel();
    });
    let cancel_err = execute_action(&action_cancel, &req_cancel, &mut |_| {}).unwrap_err();
    canceller.join().unwrap();
    assert!(
        matches!(cancel_err, ActionExecutionError::Cancelled),
        "{cancel_err:?}"
    );

    // Wait past the grandchild's 1.2s timer and confirm neither marker was created.
    thread::sleep(Duration::from_millis(1500));
    assert!(
        !marker_timeout.exists(),
        "grandchild survived process-group timeout kill!"
    );
    assert!(
        !marker_cancel.exists(),
        "grandchild survived process-group cancel kill!"
    );
}
