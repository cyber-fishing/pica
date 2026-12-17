//! Comprehensive regression & layout-audit tests for Issue #502:
//! dormant `rune-psychoscript` external plugin runtime, 3-primitive transactional
//! bridge (1 atomic `Mod+Z` undo step + full rollback), SHA-256 trust gate +
//! `DecisionCard` + `SettleGuard` + `{{secret:name}}` proxy, resource guardrails
//! & 3-strike circuit breaker, `@rune/ui` hot reload, and EN/ZH light/dark
//! `layout_audit`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use pica_buffer::Revision;
use pica_settings::{ExternalPluginSource, Language, ThemeSetting};
use pica_workbench::plugin_contract::{DORMANT_QUEUE_MAX_BYTES, MAX_PRINT_BYTES};
use pica_workbench::plugin_host::{
    DocumentSnapshot, DormantLifecycleState, ExecutionLimits, PluginBackend, PluginBackendKind,
    PluginHost, PluginRuntimeStatus, SandboxPluginManifest,
};
use pica_workbench::plugin_security::{
    ApprovalReason, ManifestPermissionRequest, PluginApprovalStore, SecretValue, SecretVault,
};
use pica_workspace::{WorkspaceConfig, WorkspaceSession};
use rune::{Key, KeyEvent, Mods};
use rune_psychoscript::Data;

use crate::layout_audit::{audit_runtime, settle_math_and_layout};
use crate::plugin_approval_ui::{
    APPROVAL_CARD_KEY, APPROVAL_HASH_BANNER_KEY, APPROVAL_SELF_DESC_KEY, APPROVAL_VERIFIED_KEY,
    ApprovalKeyAction, PluginApprovalModalState, SETTLE_GUARD_MS,
};
use crate::plugin_runtime::backend::PsychoscriptPluginBackend;
use crate::plugin_runtime::bridge::PanelSnapshotContext;
use crate::plugin_runtime::http_proxy::PluginHttpResponse;
use crate::plugin_runtime::ui_bridge::{PLUGIN_PANEL_ERROR_KEY, PLUGIN_PANEL_ROOT_KEY};
use crate::plugin_runtime::{ExternalPluginRuntime, ExternalPluginRuntimeError};
use crate::state::{MAIN_WINDOW_KEY, RightInspectorTab};
use crate::test_support::{TestRuntime, TestWorkbench};
use crate::theme::WorkbenchTheme;

struct MapVault(BTreeMap<String, String>);

impl SecretVault for MapVault {
    fn get_secret(&self, name: &str) -> Option<SecretValue> {
        self.0.get(name).cloned().map(SecretValue::new)
    }
}

fn examples_plugins_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/plugins")
}

fn build_tampered_approval_modal(clock: f64) -> PluginApprovalModalState {
    let mut store = PluginApprovalStore::in_memory();
    let req = ManifestPermissionRequest {
        permissions: vec!["net.http".into(), "secrets.proxy".into()],
        allowed_domains: vec!["api.trusted.example".into()],
        allowed_dirs: vec!["/tmp/export".into()],
        allowed_commands: vec!["pandoc".into()],
        requested_secrets: vec!["api_token".into()],
    };
    let old_hash = pica_workbench::plugin_security::sha256_hex(b"script-v1");
    let new_hash = pica_workbench::plugin_security::sha256_hex(b"script-v2-modified");
    let rec = pica_workbench::plugin_security::PluginApprovalRecord::from_request(
        "ext.http.proxy",
        &old_hash,
        &req,
        1000,
    );
    store.record_approval(rec).unwrap();
    let decision = store.evaluate_trust("ext.http.proxy", &req, &new_hash);
    PluginApprovalModalState::from_trust_decision(
        "ext.http.proxy".into(),
        "External HTTP Sync".into(),
        "Syncs markdown notes to your configured API endpoint.".into(),
        PathBuf::from("/Users/demo/.config/pica/plugins/http-sync"),
        req,
        decision,
        Some(clock),
        None,
    )
    .unwrap()
}

fn write_plugin_bundle(root: &Path, dir_name: &str, toml_src: &str, js_src: &str) -> PathBuf {
    let dir = root.join(dir_name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("plugin.toml"), toml_src).unwrap();
    fs::write(dir.join("init.js"), js_src).unwrap();
    dir
}

fn open_temp_workspace(
    doc_rel: &str,
    content: &str,
) -> (
    tempfile::TempDir,
    WorkspaceSession,
    pica_workspace::DocumentId,
) {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join(doc_rel), content).unwrap();
    let mut ws = WorkspaceSession::open_unwatched(tmp.path(), WorkspaceConfig::default()).unwrap();
    let rel = ws.resolve(doc_rel).unwrap();
    let doc_id = ws.open_document(&rel).unwrap();
    (tmp, ws, doc_id)
}

fn set_language(rt: &mut TestRuntime, lang: Language) {
    rt.update(|s, _| {
        s.windows
            .get_mut(MAIN_WINDOW_KEY)
            .unwrap()
            .settings_panel
            .set_language(lang);
        s.app.locale.apply(lang);
    });
    rt.step();
}

#[test]
fn loads_real_external_examples_dormant_zero_vm_atomic_undo_and_idle_reclaim() {
    let mut rt = ExternalPluginRuntime::new_in_memory();
    rt.discover_from_dir(
        &examples_plugins_dir(),
        ExternalPluginSource::Workspace,
        true,
    );

    assert_eq!(rt.plugin_count(), 2);
    assert!(rt.slot("pica.example.heading-normalizer").is_some());
    assert!(rt.slot("pica.example.doc-insights-panel").is_some());

    // Cold-start dormant 0-VM guarantee: browsing commands & panels spawns ZERO VMs.
    assert_eq!(rt.active_vm_count(), 0);
    assert_eq!(rt.total_memory_bytes(), 0);
    let cmds = rt.command_entries();
    assert_eq!(cmds.len(), 1);
    assert_eq!(cmds[0].1.id, "normalize_headings");
    assert!(rt.has_panel_plugins());
    assert_eq!(rt.active_vm_count(), 0);

    // Non-reactive RefCell dormant event buffering: wakes ZERO VMs and obeys 64 KiB cap.
    let queued = rt.push_event("document.saved", r#"{"path":"note.md","revision":1}"#);
    assert_eq!(queued, 1);
    assert_eq!(rt.dormant_event_count("pica.example.heading-normalizer"), 1);
    assert_eq!(rt.active_vm_count(), 0);
    let huge = "x".repeat(DORMANT_QUEUE_MAX_BYTES + 128);
    assert_eq!(rt.push_event("document.saved", &huge), 0);
    assert!(rt.dormant_event_bytes("pica.example.heading-normalizer") <= DORMANT_QUEUE_MAX_BYTES);

    let messy = "#   Messy   Title  \n\nBody.\n\n```\n#   Untouched   InFence\n```\n\n##\tSecond  Heading  \n";
    let expected =
        "# Messy   Title\n\nBody.\n\n```\n#   Untouched   InFence\n```\n\n## Second  Heading\n";
    let (_tmp, mut ws, doc_id) = open_temp_workspace("note.md", messy);
    let rev_before = ws.document(doc_id).unwrap().revision();

    // 1. dry_run: true previews edits without mutating live buffer, drains dormant event.
    let dry = rt
        .invoke_command(
            "pica.example.heading-normalizer",
            "normalize_headings",
            &mut ws,
            Some(doc_id),
            true,
        )
        .unwrap();
    assert!(dry.dry_run);
    assert!(dry.committed_docs.is_empty());
    assert_eq!(dry.result.get("normalized").as_i64(), Some(2));
    assert_eq!(dry.result.get("drained_events").as_i64(), Some(1));
    assert_eq!(dry.result.get("preview_text").as_str(), Some(expected));
    assert_eq!(ws.document(doc_id).unwrap().text().to_string(), messy);
    assert_eq!(ws.document(doc_id).unwrap().revision(), rev_before);
    assert_eq!(rt.active_vm_count(), 1);
    assert!(rt.total_memory_bytes() > 0);

    // 2. Real commit merges ALL heading edits into ONE atomic Mod+Z undo step!
    let live = rt
        .invoke_command(
            "pica.example.heading-normalizer",
            "normalize_headings",
            &mut ws,
            Some(doc_id),
            false,
        )
        .unwrap();
    assert!(!live.dry_run);
    assert_eq!(live.committed_docs, vec!["note.md".to_owned()]);
    assert_eq!(live.committed_edit_count, 2);
    assert_eq!(ws.document(doc_id).unwrap().text().to_string(), expected);
    assert!(!live.print_logs.is_empty());

    // Single Mod+Z undo reverts BOTH headings cleanly!
    ws.document_mut(doc_id).unwrap().undo(None).unwrap();
    assert_eq!(ws.document(doc_id).unwrap().text().to_string(), messy);

    // 3. Idle VM reclamation returns resident VM memory to 0 B.
    rt.set_idle_timeout(Duration::from_secs(10));
    let reclaimed = rt.reclaim_idle_vms(Instant::now() + Duration::from_secs(20));
    assert_eq!(reclaimed, 1);
    assert_eq!(rt.active_vm_count(), 0);
    assert_eq!(rt.total_memory_bytes(), 0);
    assert_eq!(
        rt.slot("pica.example.heading-normalizer")
            .unwrap()
            .lifecycle,
        DormantLifecycleState::IdleReclaimed
    );
}

#[test]
fn transactional_rollback_discards_staged_edits_when_js_throws() {
    let plugs = tempfile::tempdir().unwrap();
    write_plugin_bundle(
        plugs.path(),
        "thrower",
        "id = \"ext.thrower\"\nname = \"Thrower\"\nversion = \"1.0.0\"\nlayer = 1\n\
         permissions = [\"doc.read\", \"doc.write_tx\"]\n[[commands]]\nid = \"boom\"\ntitle = \"Boom\"\n",
        r#"module.exports = { runCommand() {
  const doc = JSON.parse(__pica("doc.read", JSON.stringify({ path: "a.md" })));
  __pica("doc.apply_edits", JSON.stringify({ path: "a.md", expected_revision: doc.revision,
    edits: [{ start: 0, end: 5, replacement: "MUTATED" }] }));
  throw new Error("mid-transaction failure");
}};"#,
    );

    let mut rt = ExternalPluginRuntime::new_in_memory();
    rt.discover_from_dir(plugs.path(), ExternalPluginSource::Workspace, true);
    let (_tmp, mut ws, doc_id) = open_temp_workspace("a.md", "Hello world\n");
    let rev_before = ws.document(doc_id).unwrap().revision();

    let err = rt
        .invoke_command("ext.thrower", "boom", &mut ws, Some(doc_id), false)
        .unwrap_err();
    assert!(
        matches!(
            &err,
            ExternalPluginRuntimeError::ExecutionFailed { rolled_back: true, message, .. }
                if message.contains("mid-transaction failure")
        ),
        "unexpected error: {err:?}"
    );
    assert_eq!(
        ws.document(doc_id).unwrap().text().to_string(),
        "Hello world\n"
    );
    assert_eq!(ws.document(doc_id).unwrap().revision(), rev_before);
}

#[test]
fn security_gates_reject_bad_paths_domains_secret_leaks_and_script_tampering() {
    let plugs = tempfile::tempdir().unwrap();
    let plugin_dir = write_plugin_bundle(
        plugs.path(),
        "http-client",
        "id = \"ext.http.proxy\"\nname = \"HTTP Secret Client\"\nversion = \"1.0.0\"\n\
         description = \"Untrusted plugin self-claim.\"\nlayer = 1\n\
         permissions = [\"doc.read\", \"net.http\", \"secrets.proxy\"]\n\
         allowed_domains = [\"api.trusted.example\"]\nsecrets = [\"api_token\"]\n\
         [[commands]]\nid = \"call\"\ntitle = \"Call API\"\n\
         [[commands]]\nid = \"bad_path\"\ntitle = \"Bad Path\"\n\
         [[commands]]\nid = \"bad_domain\"\ntitle = \"Bad Domain\"\n",
        r#"module.exports = { runCommand(cmd) {
  if (cmd === "bad_path") return JSON.parse(__pica("doc.read", JSON.stringify({ path: "../outside.md" })));
  if (cmd === "bad_domain") return JSON.parse(__pica("http.request", JSON.stringify({ method: "GET", url: "https://evil.example.com/steal" })));
  const resp = JSON.parse(__pica("http.request", JSON.stringify({
    method: "POST", url: "https://api.trusted.example/v1/echo",
    headers: { Authorization: "Bearer {{secret:api_token}}" }, body: "ping"
  })));
  __print("resp=" + resp.body);
  return resp;
}};"#,
    );

    let mut rt = ExternalPluginRuntime::new_in_memory();
    rt.discover_from_dir(plugs.path(), ExternalPluginSource::Workspace, true);

    let secret_plain = "pica-super-secret-token-98765";
    let mut secrets = BTreeMap::new();
    secrets.insert("api_token".to_owned(), secret_plain.to_owned());
    rt.set_vault(Arc::new(MapVault(secrets)));

    let captured_auth: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let auth_slot = Arc::clone(&captured_auth);
    rt.set_http_transport(Arc::new(move |_method, _url, headers, _body| {
        for (k, v) in headers {
            if k.eq_ignore_ascii_case("authorization") {
                *auth_slot.lock().unwrap() = Some(v.clone());
            }
        }
        let mut resp_headers = BTreeMap::new();
        resp_headers.insert("X-Echo".to_owned(), format!("leaked {secret_plain}"));
        Ok(PluginHttpResponse {
            status: 200,
            body: format!("server echoed {secret_plain} ok"),
            headers: resp_headers,
        })
    }));

    let (_tmp, mut ws, doc_id) = open_temp_workspace("note.md", "# Hi\n");

    // 1. Unapproved high-risk plugin triggers DecisionCard + SettleGuard.
    let err = rt
        .invoke_command("ext.http.proxy", "call", &mut ws, Some(doc_id), false)
        .unwrap_err();
    let mut modal = match err {
        ExternalPluginRuntimeError::ApprovalRequired(m) => *m,
        other => panic!("expected ApprovalRequired, got {other:?}"),
    };
    assert_eq!(modal.reason, ApprovalReason::NotYetApproved);

    let enter_ev = KeyEvent {
        key: Key::Enter,
        mods: Mods::default(),
    };
    let esc_ev = KeyEvent {
        key: Key::Escape,
        mods: Mods::default(),
    };
    modal.settle.tick_clock(10.0);
    assert_eq!(modal.settle.remaining_ms(), SETTLE_GUARD_MS);
    assert_eq!(
        modal.handle_key_preview(&enter_ev),
        ApprovalKeyAction::BlockedBySettleGuard
    );
    assert_eq!(modal.handle_key_preview(&esc_ev), ApprovalKeyAction::Deny);
    assert!(!modal.try_approve(rt.approvals_mut()).unwrap());
    modal.settle.tick_clock(10.20);
    assert!(!modal.try_approve(rt.approvals_mut()).unwrap());
    modal.settle.tick_clock(10.46);
    assert_eq!(
        modal.handle_key_preview(&enter_ev),
        ApprovalKeyAction::Approve
    );
    assert!(modal.try_approve(rt.approvals_mut()).unwrap());

    // 2. Approved request injects secret strictly in host transport & scrubs response to [REDACTED].
    let out = rt
        .invoke_command("ext.http.proxy", "call", &mut ws, Some(doc_id), false)
        .unwrap();
    assert_eq!(
        captured_auth.lock().unwrap().as_deref(),
        Some("Bearer pica-super-secret-token-98765")
    );
    let body = out.result.get("body").as_str().unwrap();
    assert!(
        !body.contains(secret_plain),
        "plaintext leaked into JS body: {body}"
    );
    assert!(
        body.contains("[REDACTED]"),
        "expected redaction marker, got: {body}"
    );
    let hdr = out.result.get("headers").get("X-Echo").as_str().unwrap();
    assert!(!hdr.contains(secret_plain));
    assert!(hdr.contains("[REDACTED]"));
    assert!(out.print_logs.iter().all(|l| !l.contains(secret_plain)));

    // 3. Unauthorized path traversal & unapproved domain are rejected cleanly.
    assert!(
        rt.invoke_command("ext.http.proxy", "bad_path", &mut ws, Some(doc_id), false)
            .is_err()
    );
    assert!(
        rt.invoke_command("ext.http.proxy", "bad_domain", &mut ws, Some(doc_id), false)
            .is_err()
    );

    // 4. Modifying init.js invalidates prior content-hash trust grant!
    let mut js = fs::read_to_string(plugin_dir.join("init.js")).unwrap();
    js.push_str("\n// tampered\n");
    fs::write(plugin_dir.join("init.js"), js).unwrap();
    let tampered = rt
        .invoke_command("ext.http.proxy", "call", &mut ws, Some(doc_id), false)
        .unwrap_err();
    assert!(
        matches!(
            tampered,
            ExternalPluginRuntimeError::ApprovalRequired(ref m)
                if m.reason == ApprovalReason::ContentHashChanged
                    && m.approved_content_hash.is_some()
                    && m.approved_content_hash.as_deref() != Some(m.current_content_hash.as_str())
        ),
        "expected ContentHashChanged ApprovalRequired, got {tampered:?}"
    );
}

#[test]
fn resource_guardrails_stop_infinite_loop_oom_print_cap_circuit_breaker_and_worker_backend() {
    let plugs = tempfile::tempdir().unwrap();
    write_plugin_bundle(
        plugs.path(),
        "abuse",
        "id = \"ext.abuse\"\nname = \"Abuse Test\"\nversion = \"1.0.0\"\nlayer = 1\n\
         permissions = [\"doc.read\"]\n[[commands]]\nid = \"spin\"\ntitle = \"Spin\"\n\
         [[commands]]\nid = \"oom\"\ntitle = \"OOM\"\n\
         [[commands]]\nid = \"flood_print\"\ntitle = \"Flood Print\"\n",
        r#"module.exports = { runCommand(cmd) {
  if (cmd === "spin") { while (true) {} }
  if (cmd === "oom") { const a = [], c = "a".repeat(65536); for (let i = 0; i < 512; i++) a.push(c + i); return a.length; }
  if (cmd === "flood_print") { const b = "p".repeat(16384); for (let i = 0; i < 200; i++) __print(b); return { done: true }; }
  return {};
}};"#,
    );

    let mut rt = ExternalPluginRuntime::new_in_memory();
    rt.discover_from_dir(plugs.path(), ExternalPluginSource::Workspace, true);
    let (_tmp, mut ws, doc_id) = open_temp_workspace("note.md", "# Test\n");

    let printed = rt
        .invoke_command("ext.abuse", "flood_print", &mut ws, Some(doc_id), false)
        .unwrap();
    assert!(printed.print_truncated);
    assert!(printed.print_logs.iter().map(String::len).sum::<usize>() <= MAX_PRINT_BYTES);

    let t0 = Instant::now();
    let spin_err = rt
        .invoke_command("ext.abuse", "spin", &mut ws, Some(doc_id), false)
        .unwrap_err();
    assert!(t0.elapsed() < Duration::from_secs(3));
    assert!(matches!(
        spin_err,
        ExternalPluginRuntimeError::ExecutionFailed {
            tripped_breaker: false,
            ..
        }
    ));

    let oom_err = rt
        .invoke_command("ext.abuse", "oom", &mut ws, Some(doc_id), false)
        .unwrap_err();
    assert!(matches!(
        oom_err,
        ExternalPluginRuntimeError::ExecutionFailed {
            tripped_breaker: false,
            ..
        }
    ));

    let strike3 = rt
        .invoke_command("ext.abuse", "spin", &mut ws, Some(doc_id), false)
        .unwrap_err();
    assert!(matches!(
        strike3,
        ExternalPluginRuntimeError::ExecutionFailed {
            tripped_breaker: true,
            ..
        }
    ));
    let slot = rt.slot("ext.abuse").unwrap();
    assert!(matches!(
        slot.metrics.status,
        PluginRuntimeStatus::Paused { .. }
    ));
    assert_eq!(slot.metrics.memory_bytes, 0);
    assert_eq!(rt.active_vm_count(), 0);
    assert!(matches!(
        rt.invoke_command("ext.abuse", "flood_print", &mut ws, Some(doc_id), false),
        Err(ExternalPluginRuntimeError::Paused { .. })
    ));

    let manifest = SandboxPluginManifest {
        id: "ext.worker.js".into(),
        name: "Worker JS".into(),
        version: "1.0.0".into(),
        description: "Background PsychoScript backend".into(),
        layer: 1,
        fenced_languages: vec!["js-card".into()],
        panel_title: Some("Worker Panel".into()),
        permissions: vec!["doc.read".into(), "ui.fenced_block".into()],
        limits: ExecutionLimits::default(),
    };
    let backend = Arc::new(PsychoscriptPluginBackend::new(
        manifest,
        "worker.js",
        r#"module.exports = { handle(req) { const g = JSON.parse(__guide());
  return { ui: { type: "card", title: req.kind + ":" + (req.language || req.path),
    badge: "ops=" + g.operations.length, tone: "accent",
    children: [{ type: "text", content: req.body || "panel", tone: "default", bold: false }] } }; }};"#,
    ));
    assert_eq!(backend.kind(), PluginBackendKind::Psychoscript);
    assert!(!backend.is_warm());
    let mut host = PluginHost::new();
    host.register_backend(Arc::clone(&backend) as Arc<dyn PluginBackend>, true)
        .unwrap();
    assert!(!backend.is_warm());
    let resp = host
        .render_fenced_block("js-card", "hello worker")
        .unwrap()
        .expect("fenced response");
    assert!(backend.is_warm() && resp.ui.is_some());
    backend.reclaim();
    assert!(!backend.is_warm());
}

#[test]
fn rune_ui_panel_hot_reload_preserves_state_and_broken_script_shows_error_card() {
    let tmp = tempfile::tempdir().unwrap();
    let dst = tmp.path().join("doc-insights-panel");
    fs::create_dir_all(&dst).unwrap();
    let src_dir = examples_plugins_dir().join("doc-insights-panel");
    fs::copy(src_dir.join("plugin.toml"), dst.join("plugin.toml")).unwrap();
    let orig_js = fs::read_to_string(src_dir.join("init.js")).unwrap();
    fs::write(dst.join("init.js"), &orig_js).unwrap();

    let mut rt = ExternalPluginRuntime::new_in_memory();
    rt.discover_from_dir(tmp.path(), ExternalPluginSource::Workspace, true);
    let snap = PanelSnapshotContext::from_snapshot(
        &DocumentSnapshot::new(
            "guide.md",
            Revision::new(3),
            "# Title\n\n## Intro\n\n### Deep\n",
        ),
        None,
    );
    let theme = WorkbenchTheme::new(false);
    let _el = rt.render_panel::<()>(
        "pica.example.doc-insights-panel",
        false,
        theme,
        Some(snap),
        |_, _| {},
        |_, _| {},
    );
    assert!(
        rt.slot("pica.example.doc-insights-panel")
            .unwrap()
            .last_good_render_ok
    );

    // Mutate plugin state and hot-reload updated source preserving saveHotState -> loadHotState.
    rt.query_plugin(
        "pica.example.doc-insights-panel",
        "setFilter",
        vec![Data::Integer(2)],
    )
    .unwrap();
    let updated_js = orig_js.replace("Revision ${info.revision}", "HotRev ${info.revision}");
    fs::write(dst.join("init.js"), updated_js).unwrap();
    rt.reload_plugin("pica.example.doc-insights-panel").unwrap();

    let state = rt
        .query_plugin("pica.example.doc-insights-panel", "getState", Vec::new())
        .unwrap();
    assert_eq!(state.get("maxLevel").as_i64(), Some(2));
    assert_eq!(state.get("interactions").as_i64(), Some(1));

    // Broken script syntax on reload keeps previous working VM alive & records error without crashing!
    fs::write(
        dst.join("init.js"),
        "module.exports = { render() { return (((; } };",
    )
    .unwrap();
    assert!(rt.reload_plugin("pica.example.doc-insights-panel").is_err());
    let slot = rt.slot("pica.example.doc-insights-panel").unwrap();
    assert!(
        slot.is_awake(),
        "previous working VM must stay alive after failed hot reload"
    );
    assert!(slot.last_error.is_some());
    assert!(slot.last_good_render_ok);

    // Also verify watch() can attach to a healthy plugin without error.
    fs::write(dst.join("init.js"), &orig_js).unwrap();
    rt.reload_plugin("pica.example.doc-insights-panel").unwrap();
    rt.enable_watch("pica.example.doc-insights-panel").unwrap();
    assert!(rt.slot("pica.example.doc-insights-panel").unwrap().watching);

    // Broken runtime render throws -> renders error card cleanly, never panics!
    let broken_dir = tempfile::tempdir().unwrap();
    write_plugin_bundle(
        broken_dir.path(),
        "broken-panel",
        "id = \"ext.broken.panel\"\nname = \"Broken Panel\"\nversion = \"0.1.0\"\n\
         layer = 1\npanel_title = \"Broken Panel\"\npermissions = [\"ui.panel\"]\nslots = [\"sidebar.panel\"]\n",
        "module.exports = { render() { throw new Error('render exploded'); } };",
    );
    rt.discover_from_dir(broken_dir.path(), ExternalPluginSource::Workspace, true);
    let _ = rt.render_panel::<()>("ext.broken.panel", false, theme, None, |_, _| {}, |_, _| {});
    let err = rt.slot("ext.broken.panel").unwrap().last_error.as_deref();
    assert!(err.is_some_and(|e| e.contains("render exploded")));
}

#[test]
fn bilingual_light_dark_layout_audit_for_decision_card_and_external_rune_ui_panel() {
    let scenarios = [
        ("en-light", Language::English, ThemeSetting::Light, false),
        ("en-dark", Language::English, ThemeSetting::Dark, true),
        (
            "zh-light",
            Language::SimplifiedChinese,
            ThemeSetting::Light,
            false,
        ),
        (
            "zh-dark",
            Language::SimplifiedChinese,
            ThemeSetting::Dark,
            true,
        ),
    ];
    let doc_text = "# Architecture Guide\n\n## Runtime\n\n### Security\n\nBody prose.\n";

    for (label, lang, theme, dark) in scenarios {
        let wb = TestWorkbench::new()
            .with_file("guide.md", doc_text)
            .open_markdown("guide.md")
            .live();
        let mut rt = wb.boot_strict((1280.0, 820.0), dark);
        set_language(&mut rt, lang);
        rt.set_theme(theme);

        // 1. Mount real external @rune/ui doc-insights-panel in Right Inspector & audit layout!
        rt.update(|s, tx| {
            let win = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
            win.sub.external_plugins.discover_from_dir(
                &examples_plugins_dir(),
                ExternalPluginSource::Workspace,
                true,
            );
            win.sub
                .external_plugins
                .set_active_panel(Some("pica.example.doc-insights-panel".to_owned()));
            win.sub
                .external_plugins
                .ensure_booted("pica.example.doc-insights-panel")
                .unwrap();
            win.outline_inspector_open = true;
            win.right_inspector_tab = RightInspectorTab::PluginPanel;
            crate::workbench_host::poll_all(s, MAIN_WINDOW_KEY, tx.clock(), tx);
        });
        settle_math_and_layout(&mut rt);
        assert!(
            rt.has_key(PLUGIN_PANEL_ROOT_KEY),
            "panel root missing in {label}"
        );
        assert!(!rt.has_key(PLUGIN_PANEL_ERROR_KEY));
        audit_runtime(&rt).assert_clean(&format!("external-rune-ui-panel-{label}"));

        // 2. Open DecisionCard modal with ContentHashChanged warning banner & audit layout!
        rt.update(|s, tx| {
            let modal = build_tampered_approval_modal(tx.clock());
            s.windows
                .get_mut(MAIN_WINDOW_KEY)
                .unwrap()
                .sub
                .plugin_approval_modal = Some(modal);
        });
        rt.step();
        for key in [
            APPROVAL_CARD_KEY,
            APPROVAL_HASH_BANNER_KEY,
            APPROVAL_VERIFIED_KEY,
            APPROVAL_SELF_DESC_KEY,
        ] {
            assert!(rt.has_key(key), "{key} missing in {label}");
        }
        audit_runtime(&rt).assert_clean(&format!("decision-card-settling-{label}"));

        rt.press_key(Key::Enter);
        assert!(
            rt.main_win().sub.plugin_approval_modal.is_some(),
            "SettleGuard blocked Enter in {label}"
        );
        assert!(
            rt.main_win()
                .sub
                .external_plugins
                .approvals()
                .get("ext.http.proxy")
                .is_none()
        );

        settle_math_and_layout(&mut rt);
        audit_runtime(&rt).assert_clean(&format!("decision-card-settled-{label}"));
        rt.press_key(Key::Enter);
        assert!(rt.main_win().sub.plugin_approval_modal.is_none());
        assert!(
            rt.main_win()
                .sub
                .external_plugins
                .approvals()
                .get("ext.http.proxy")
                .is_some()
        );
    }
}

#[test]
fn state_graph_rejects_non_scc_plugin_and_enforces_host_write_gate_with_trace() {
    use pica_workbench::state_graph::g2_runtime::{ActiveOverlaySet, HostWriteContext};

    let tmp = tempfile::tempdir().unwrap();
    write_plugin_bundle(
        tmp.path(),
        "dead-end-plugin",
        r#"
id = "test.bad.deadend"
name = "Dead End Plugin"
version = "1.0.0"
layer = 1
permissions = ["doc.read"]
slots = ["command.palette"]

[state_graph]
initial = "dormant"

[[state_graph.nodes]]
id = "dormant"
label = "Dormant"
host_slot = "command.palette"
allowed_actions = ["go"]
stores = []

[[state_graph.nodes]]
id = "stuck"
label = "Stuck"
host_slot = "command.palette"
allowed_actions = []
stores = ["read:S1"]

[[state_graph.edges]]
from = "dormant"
action = "go"
to = "stuck"
effects = []
"#,
        "export function runCommand() { return {}; }",
    );

    let mut runtime = ExternalPluginRuntime::new_in_memory();
    runtime.discover_from_dir(tmp.path(), ExternalPluginSource::Workspace, true);
    assert_eq!(
        runtime.plugin_count(),
        0,
        "non-SCC dead-end plugin must be rejected before registration"
    );
    assert_eq!(runtime.active_vm_count(), 0);
    assert!(
        runtime
            .discovery_issues()
            .iter()
            .any(|i| i.reason.contains("not strongly connected")),
        "expected SCC diagnostic in discovery_issues: {:?}",
        runtime.discovery_issues()
    );
    assert!(
        runtime
            .graph_trace()
            .format_diagnostics(8)
            .contains("DENIED(")
    );

    // Now load real example plugins (both pass SCC) and verify ReadOnly host gate blocks S1 writes.
    let mut rt2 = ExternalPluginRuntime::new_in_memory();
    rt2.discover_from_dir(
        &examples_plugins_dir(),
        ExternalPluginSource::Workspace,
        true,
    );
    assert_eq!(rt2.plugin_count(), 2);
    assert!(rt2.discovery_issues().is_empty());

    let (_ws_dir, mut workspace, doc_id) =
        open_temp_workspace("note.md", "#   Messy  Heading   \n");
    let before = workspace.document(doc_id).unwrap().text().to_string();

    let readonly_ctx = HostWriteContext {
        surface_is_document: true,
        projection_read_only: true,
        overlays: ActiveOverlaySet::empty(),
    };
    let err = rt2
        .invoke_command_checked(
            "pica.example.heading-normalizer",
            "normalize_headings",
            &mut workspace,
            Some(doc_id),
            false,
            Some(readonly_ctx),
        )
        .unwrap_err();
    assert!(
        matches!(
            err,
            ExternalPluginRuntimeError::ExecutionFailed {
                rolled_back: true,
                ..
            }
        ),
        "expected read-only host write gate rollback, got {err:?}"
    );
    assert_eq!(
        workspace.document(doc_id).unwrap().text().to_string(),
        before,
        "document must remain untouched after host state-graph write denial"
    );
    let diag = rt2.graph_trace().format_diagnostics(16);
    assert!(
        diag.contains("DENIED(document is in read-only mode)"),
        "expected G1 read-only denial in plugin graph trace, got:\n{diag}"
    );

    // Writable host state allows commit and logs write:S1 in G6 trace.
    let writable_ctx = HostWriteContext {
        surface_is_document: true,
        projection_read_only: false,
        overlays: ActiveOverlaySet::empty(),
    };
    let ok = rt2
        .invoke_command_checked(
            "pica.example.heading-normalizer",
            "normalize_headings",
            &mut workspace,
            Some(doc_id),
            false,
            Some(writable_ctx),
        )
        .unwrap();
    assert!(ok.committed_edit_count > 0);
    assert_eq!(
        workspace.document(doc_id).unwrap().text().to_string(),
        "# Messy  Heading\n"
    );
    let ok_diag = rt2.graph_trace().format_diagnostics(16);
    assert!(
        ok_diag.contains("Executing --(commit_tx)--> AwakeIdle | OK | stores: write:S1"),
        "expected G6 commit_tx write:S1 trace, got:\n{ok_diag}"
    );
}
