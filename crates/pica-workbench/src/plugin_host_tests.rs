use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use pica_buffer::{
    BufferOffset, Revision, Rope, SelectionSet, TextEdit, TransactionOrigin, UndoPolicy,
};

use super::*;

struct ThreadIdProbePlugin {
    caller_thread: thread::ThreadId,
}

impl SandboxPlugin for ThreadIdProbePlugin {
    fn manifest(&self) -> SandboxPluginManifest {
        SandboxPluginManifest {
            id: "test.thread-probe".to_owned(),
            name: "Thread Probe".to_owned(),
            version: "0.1.0".to_owned(),
            description: "Verifies execution off the caller thread.".to_owned(),
            layer: 1,
            fenced_languages: vec!["probe".to_owned()],
            panel_title: None,
            permissions: vec!["ui.fenced_block".to_owned()],
            limits: ExecutionLimits::default(),
        }
    }

    fn handle(
        &self,
        _request: &PluginRequest,
        ctx: &SandboxContext,
    ) -> Result<PluginResponse, SandboxAbort> {
        ctx.consume_fuel(1)?;
        assert_ne!(
            thread::current().id(),
            self.caller_thread,
            "plugin must NEVER execute on the main/caller thread"
        );
        Ok(PluginResponse {
            ui: Some(PluginUiNode::Text {
                content: "background-ok".to_owned(),
                tone: UiTone::Success,
                bold: false,
            }),
            proposals: Vec::new(),
            memory_bytes: 4096,
        })
    }
}

struct CooperativeInfiniteLoopPlugin;

impl SandboxPlugin for CooperativeInfiniteLoopPlugin {
    fn manifest(&self) -> SandboxPluginManifest {
        SandboxPluginManifest {
            id: "test.loop-fuel".to_owned(),
            name: "Cooperative Infinite Loop".to_owned(),
            version: "0.1.0".to_owned(),
            description: "Spins consuming fuel until aborted.".to_owned(),
            layer: 1,
            fenced_languages: vec!["loop-fuel".to_owned()],
            panel_title: None,
            permissions: Vec::new(),
            limits: ExecutionLimits {
                max_fuel: 20_000,
                timeout_ms: 250,
                ..ExecutionLimits::default()
            },
        }
    }

    fn handle(
        &self,
        _request: &PluginRequest,
        ctx: &SandboxContext,
    ) -> Result<PluginResponse, SandboxAbort> {
        loop {
            ctx.consume_fuel(10)?;
        }
    }
}

struct UncooperativeInfiniteLoopPlugin;

impl SandboxPlugin for UncooperativeInfiniteLoopPlugin {
    fn manifest(&self) -> SandboxPluginManifest {
        SandboxPluginManifest {
            id: "test.loop-watchdog".to_owned(),
            name: "Uncooperative Infinite Loop".to_owned(),
            version: "0.1.0".to_owned(),
            description: "Ignores fuel and sleeps/loops until watchdog trips.".to_owned(),
            layer: 1,
            fenced_languages: vec!["loop-watchdog".to_owned()],
            panel_title: None,
            permissions: Vec::new(),
            limits: ExecutionLimits {
                timeout_ms: 150,
                max_consecutive_failures: 3,
                ..ExecutionLimits::default()
            },
        }
    }

    fn handle(
        &self,
        _request: &PluginRequest,
        ctx: &SandboxContext,
    ) -> Result<PluginResponse, SandboxAbort> {
        // Simulate a rogue loop that ignores consume_fuel and only notices
        // cancellation eventually (so the watchdog timer MUST abort the caller).
        let deadline = Instant::now() + Duration::from_secs(3);
        while !ctx.is_cancelled() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        Ok(PluginResponse::default())
    }
}

struct UnsafeSvgPlugin;

impl SandboxPlugin for UnsafeSvgPlugin {
    fn manifest(&self) -> SandboxPluginManifest {
        SandboxPluginManifest {
            id: "test.unsafe-svg".to_owned(),
            name: "Unsafe SVG".to_owned(),
            version: "0.1.0".to_owned(),
            description: "Attempts to inject a script tag inside SVG.".to_owned(),
            layer: 1,
            fenced_languages: vec!["evil-svg".to_owned()],
            panel_title: None,
            permissions: Vec::new(),
            limits: ExecutionLimits::default(),
        }
    }

    fn handle(
        &self,
        _request: &PluginRequest,
        _ctx: &SandboxContext,
    ) -> Result<PluginResponse, SandboxAbort> {
        Ok(PluginResponse {
            ui: Some(PluginUiNode::Svg {
                width: 64,
                height: 64,
                markup: "<svg><script>alert(1)</script></svg>".to_owned(),
            }),
            proposals: Vec::new(),
            memory_bytes: 1024,
        })
    }
}

#[test]
fn plugins_execute_strictly_on_background_worker_threads() {
    let mut host = PluginHost::new();
    let summary = host
        .register(
            ThreadIdProbePlugin {
                caller_thread: thread::current().id(),
            },
            true,
        )
        .unwrap();
    assert!(
        summary.metrics.load_ms < TARGET_LOAD_MS,
        "cold load {} ms exceeded 20ms target",
        summary.metrics.load_ms
    );
    let res = host
        .render_fenced_block("probe", "ping")
        .unwrap()
        .expect("handled");
    assert!(matches!(res.ui, Some(PluginUiNode::Text { .. })));
}

const TEST_CARD_PLUGIN_ID: &str = "test.fixture.card";
const TEST_PANEL_PLUGIN_ID: &str = "test.fixture.panel";

struct FixtureCardPlugin;

impl SandboxPlugin for FixtureCardPlugin {
    fn manifest(&self) -> SandboxPluginManifest {
        SandboxPluginManifest {
            id: TEST_CARD_PLUGIN_ID.to_owned(),
            name: "Fixture Card".to_owned(),
            version: "1.0.0".to_owned(),
            description: "Minimal test fixture fenced-block plugin.".to_owned(),
            layer: 1,
            fenced_languages: vec!["fixture-card".to_owned()],
            panel_title: None,
            permissions: vec!["ui.fenced_block".to_owned()],
            limits: ExecutionLimits::default(),
        }
    }

    fn handle(
        &self,
        request: &PluginRequest,
        ctx: &SandboxContext,
    ) -> Result<PluginResponse, SandboxAbort> {
        let PluginRequest::RenderFencedBlock { body, .. } = request else {
            return Err(SandboxAbort::RuntimeError(
                "fixture-card only handles RenderFencedBlock".to_owned(),
            ));
        };
        ctx.consume_fuel(12)?;
        ctx.track_allocation(body.len().saturating_add(256))?;
        let ui = PluginUiNode::Card {
            title: "Fixture Card".to_owned(),
            subtitle: Some("Layer 1".to_owned()),
            badge: Some("OK".to_owned()),
            tone: UiTone::Accent,
            children: vec![PluginUiNode::Text {
                content: body.clone(),
                tone: UiTone::Default,
                bold: false,
            }],
        };
        let memory_bytes = ui.estimated_bytes().saturating_add(4096);
        Ok(PluginResponse {
            ui: Some(ui),
            proposals: Vec::new(),
            memory_bytes,
        })
    }
}

struct FixturePanelPlugin;

impl SandboxPlugin for FixturePanelPlugin {
    fn manifest(&self) -> SandboxPluginManifest {
        SandboxPluginManifest {
            id: TEST_PANEL_PLUGIN_ID.to_owned(),
            name: "Fixture Panel".to_owned(),
            version: "1.0.0".to_owned(),
            description: "Minimal test fixture panel and proposal plugin.".to_owned(),
            layer: 1,
            fenced_languages: Vec::new(),
            panel_title: Some("Fixture Panel".to_owned()),
            permissions: vec![
                "doc.read".to_owned(),
                "ui.panel".to_owned(),
                "doc.propose_edit".to_owned(),
            ],
            limits: ExecutionLimits::default(),
        }
    }

    fn handle(
        &self,
        request: &PluginRequest,
        ctx: &SandboxContext,
    ) -> Result<PluginResponse, SandboxAbort> {
        ctx.consume_fuel(16)?;
        match request {
            PluginRequest::RenderPanel { snapshot } => {
                ctx.track_allocation(snapshot.text.len().min(65_536).saturating_add(512))?;
                let ui = PluginUiNode::Card {
                    title: snapshot
                        .title
                        .clone()
                        .unwrap_or_else(|| snapshot.path.clone()),
                    subtitle: Some(format!("Rev {}", snapshot.revision.get())),
                    badge: Some(format!("{} B", snapshot.text.len())),
                    tone: UiTone::Accent,
                    children: vec![PluginUiNode::KeyValue {
                        key: "Bytes".to_owned(),
                        value: snapshot.text.len().to_string(),
                        tone: UiTone::Default,
                    }],
                };
                let memory_bytes = ui.estimated_bytes().saturating_add(4096);
                Ok(PluginResponse {
                    ui: Some(ui),
                    proposals: Vec::new(),
                    memory_bytes,
                })
            }
            PluginRequest::Action { action, snapshot } => {
                if action != "prepend_banner" {
                    return Err(SandboxAbort::RuntimeError(format!(
                        "unsupported action '{action}'"
                    )));
                }
                let proposal = PluginEditProposal {
                    plugin_id: TEST_PANEL_PLUGIN_ID.to_owned(),
                    base_revision: snapshot.revision,
                    summary: "Prepend fixture banner".to_owned(),
                    edits: vec![TextEdit::insert(
                        BufferOffset::new(0),
                        "> Fixture banner\n\n".to_owned(),
                    )],
                };
                Ok(PluginResponse {
                    ui: None,
                    proposals: vec![proposal],
                    memory_bytes: 4096,
                })
            }
            PluginRequest::RenderFencedBlock { .. } => Err(SandboxAbort::RuntimeError(
                "fixture-panel does not render fenced blocks".to_owned(),
            )),
        }
    }
}

fn fixture_host() -> PluginHost {
    let mut host = PluginHost::new();
    host.register(FixtureCardPlugin, true).unwrap();
    host.register(FixturePanelPlugin, true).unwrap();
    host
}

#[test]
fn sandbox_plugins_produce_native_ui_and_version_checked_proposals() {
    let mut host = fixture_host();

    // 1. Custom fenced-block renderer plugin
    let card = host
        .render_fenced_block("fixture-card", "Main thread stays 60 FPS.")
        .unwrap()
        .expect("fixture-card response");
    match card.ui.expect("card ui") {
        PluginUiNode::Card {
            title,
            subtitle,
            badge,
            children,
            ..
        } => {
            assert_eq!(title, "Fixture Card");
            assert_eq!(subtitle.as_deref(), Some("Layer 1"));
            assert_eq!(badge.as_deref(), Some("OK"));
            assert_eq!(children.len(), 1);
        }
        other => panic!("expected Card, got {other:?}"),
    }

    // 2. Sidebar panel plugin
    let snapshot = DocumentSnapshot::new(
        "notes/design.md",
        Revision::new(7),
        "# 插件架构设计\n\nPica uses a background worker pool.\n",
    );
    let panel = host
        .render_panel(TEST_PANEL_PLUGIN_ID, snapshot.clone())
        .unwrap();
    assert!(matches!(panel.ui, Some(PluginUiNode::Card { .. })));

    // Action emits a version-checked TransactionOrigin::Plugin proposal.
    let action_res = host
        .invoke(
            TEST_PANEL_PLUGIN_ID,
            PluginRequest::Action {
                action: "prepend_banner".to_owned(),
                snapshot: snapshot.clone(),
            },
        )
        .unwrap();
    assert_eq!(action_res.proposals.len(), 1);
    let proposal = &action_res.proposals[0];
    assert!(proposal.validate_revision(Revision::new(7)).is_ok());
    assert!(matches!(
        proposal.validate_revision(Revision::new(8)),
        Err(PluginHostError::StaleRevision { .. })
    ));
    let tx = proposal.into_transaction();
    assert_eq!(
        tx.origin,
        TransactionOrigin::Plugin {
            plugin_id: TEST_PANEL_PLUGIN_ID.to_owned(),
        }
    );
    let rope = Rope::from(snapshot.text.as_ref());
    let (updated, _) = tx
        .apply(&rope, &SelectionSet::caret(BufferOffset::new(0)))
        .unwrap();
    assert!(updated.to_string().starts_with("> Fixture banner"));

    // Disabling immediately frees resident memory.
    assert!(host.set_enabled(TEST_PANEL_PLUGIN_ID, false).unwrap());
    let m = host.metrics(TEST_PANEL_PLUGIN_ID).unwrap().clone();
    assert_eq!(m.memory_bytes, 0);
    assert_eq!(m.status, PluginRuntimeStatus::Disabled);
}

#[test]
fn infinite_loop_watchdog_aborts_within_500ms_and_auto_pauses_after_3_strikes() {
    let mut host = fixture_host();
    host.register(CooperativeInfiniteLoopPlugin, true).unwrap();
    host.register(UncooperativeInfiniteLoopPlugin, true)
        .unwrap();

    // Cooperative fuel-checked infinite loop aborts almost instantly.
    let fuel_start = Instant::now();
    let fuel_err = host
        .invoke(
            "test.loop-fuel",
            PluginRequest::RenderFencedBlock {
                language: "loop-fuel".to_owned(),
                body: String::new(),
            },
        )
        .unwrap_err();
    assert!(matches!(fuel_err, PluginHostError::Timeout { .. }));
    assert!(
        fuel_start.elapsed() < Duration::from_millis(200),
        "fuel loop took {:?}",
        fuel_start.elapsed()
    );

    // Uncooperative infinite loop aborts within <= 500 ms AND auto-pauses after 3 strikes!
    for strike in 1..=3 {
        let start = Instant::now();
        let err = host
            .invoke(
                "test.loop-watchdog",
                PluginRequest::RenderFencedBlock {
                    language: "loop-watchdog".to_owned(),
                    body: String::new(),
                },
            )
            .unwrap_err();
        let elapsed = start.elapsed();
        assert!(
            matches!(err, PluginHostError::Timeout { .. }),
            "strike {strike}: expected Timeout, got {err:?}"
        );
        assert!(
            elapsed <= Duration::from_millis(500),
            "strike {strike}: watchdog took {elapsed:?} (> 500 ms!)"
        );
    }

    // 4th call must immediately see Paused status without blocking, and memory is freed.
    let paused_err = host
        .invoke(
            "test.loop-watchdog",
            PluginRequest::RenderFencedBlock {
                language: "loop-watchdog".to_owned(),
                body: String::new(),
            },
        )
        .unwrap_err();
    assert!(matches!(paused_err, PluginHostError::Paused { .. }));
    let metrics = host.metrics("test.loop-watchdog").unwrap();
    assert_eq!(metrics.timeout_count, 3);
    assert_eq!(metrics.memory_bytes, 0);
    assert_eq!(metrics.health(), PluginHealthSeverity::Paused);
    assert!(metrics.paused_reason().is_some());

    // Healthy sibling plugin remains completely unblocked and responsive!
    let healthy = host
        .render_fenced_block("fixture-card", "60 FPS intact.")
        .unwrap();
    assert!(healthy.is_some());
}

#[test]
fn rejects_unsafe_svg_script_markup() {
    let mut host = PluginHost::new();
    host.register(UnsafeSvgPlugin, true).unwrap();
    let err = host.render_fenced_block("evil-svg", "").unwrap_err();
    assert!(matches!(err, PluginHostError::ExecutionFailed { .. }));
}

#[test]
fn reproducible_sandbox_micro_benchmark() {
    // 1. Layer 0 declarative TOML pack load latency & memory footprint.
    let pack_toml = r###"
id = "pack.bench-editorial"
name = "Bench Editorial"
version = "1.0.0"
description = "Benchmark Layer 0 pack with theme, snippets, template, and export preset."
layer = 0
permissions = ["theme", "styles", "snippets", "templates", "export_presets"]

[theme]
base = "light"
accent = "amber"

[theme.styles.h1]
color = "#8B4513"
font_scale = 1.9

[[snippets]]
trigger = "callout"
title = "Callout"
body = "```callout-card\ntitle: Note\nBody\n```"

[[templates]]
id = "spec"
title = "Spec"
filename_pattern = "spec.md"
body = "# Spec\n\n## Goals\n"

[[export_presets]]
id = "pdf"
title = "PDF"
format = "pdf"
standalone = true
"###;
    let pack_start = Instant::now();
    let pack = pica_settings::PackManifest::parse_toml(pack_toml).unwrap();
    let pack_load_ms = pack_start.elapsed().as_secs_f64() * 1000.0;
    let pack_mem_bytes = pack.estimated_memory_bytes();
    assert!(pack_mem_bytes < 1024 * 1024);

    // 2. Layer 1 sandbox host cold load + steady-state call latency + throughput.
    let mut host = fixture_host();
    let snapshot = DocumentSnapshot::new(
        "bench.md",
        Revision::new(1),
        "# 基准测试文档\n\n".to_owned()
            + &"Pica sandbox benchmark paragraph with 中文内容 and [link](https://example.com).\n\n"
                .repeat(40),
    );
    let iterations = 200;
    let bench_start = Instant::now();
    for _ in 0..iterations {
        let res = host
            .render_panel(TEST_PANEL_PLUGIN_ID, snapshot.clone())
            .unwrap();
        assert!(res.ui.is_some());
    }
    let total = bench_start.elapsed();
    let throughput = (iterations as f64) / total.as_secs_f64();
    let m = host.metrics(TEST_PANEL_PLUGIN_ID).unwrap().clone();
    assert!(m.load_ms < TARGET_LOAD_MS);
    assert!(m.p95_call_ms < CALL_WARNING_MS);
    assert!(m.memory_bytes < 1024 * 1024);

    // 3. Fenced-block throughput.
    let card_start = Instant::now();
    for _ in 0..iterations {
        let res = host
            .render_fenced_block("fixture-card", "Fast native Rune UI.")
            .unwrap();
        assert!(res.is_some());
    }
    let card_m = host.metrics(TEST_CARD_PLUGIN_ID).unwrap().clone();
    let card_throughput = (iterations as f64) / card_start.elapsed().as_secs_f64();

    // 4. Watchdog abort latency for cooperative (fuel) and uncooperative infinite loops.
    host.register(CooperativeInfiniteLoopPlugin, true).unwrap();
    host.register(UncooperativeInfiniteLoopPlugin, true)
        .unwrap();
    let fuel_start = Instant::now();
    let _ = host.invoke(
        "test.loop-fuel",
        PluginRequest::RenderFencedBlock {
            language: "loop-fuel".to_owned(),
            body: String::new(),
        },
    );
    let fuel_abort_ms = fuel_start.elapsed().as_secs_f64() * 1000.0;

    let watchdog_start = Instant::now();
    let _ = host.invoke(
        "test.loop-watchdog",
        PluginRequest::RenderFencedBlock {
            language: "loop-watchdog".to_owned(),
            body: String::new(),
        },
    );
    let watchdog_abort_ms = watchdog_start.elapsed().as_secs_f64() * 1000.0;
    assert!(watchdog_abort_ms <= 500.0);

    println!(
        "BENCH_LAYER0: load_ms={pack_load_ms:.3} mem_bytes={pack_mem_bytes}\n\
         BENCH_DOC_STATS: load_ms={:.3} avg_ms={:.3} p95_ms={:.3} max_ms={:.3} mem_bytes={} throughput_cps={throughput:.1}\n\
         BENCH_CALLOUT_CARD: load_ms={:.3} avg_ms={:.3} p95_ms={:.3} max_ms={:.3} mem_bytes={} throughput_cps={card_throughput:.1}\n\
         BENCH_WATCHDOG: fuel_abort_ms={fuel_abort_ms:.3} watchdog_abort_ms={watchdog_abort_ms:.3}",
        m.load_ms,
        m.avg_call_ms,
        m.p95_call_ms,
        m.max_call_ms,
        m.memory_bytes,
        card_m.load_ms,
        card_m.avg_call_ms,
        card_m.p95_call_ms,
        card_m.max_call_ms,
        card_m.memory_bytes,
    );
}

struct MockDormantBackend {
    kind: PluginBackendKind,
    id: &'static str,
    warm: AtomicBool,
    wake_count: AtomicU64,
    reclaim_count: AtomicU64,
}

impl MockDormantBackend {
    fn new(kind: PluginBackendKind, id: &'static str) -> Self {
        Self {
            kind,
            id,
            warm: AtomicBool::new(false),
            wake_count: AtomicU64::new(0),
            reclaim_count: AtomicU64::new(0),
        }
    }
}

impl PluginBackend for MockDormantBackend {
    fn kind(&self) -> PluginBackendKind {
        self.kind
    }

    fn manifest(&self) -> SandboxPluginManifest {
        SandboxPluginManifest {
            id: self.id.to_owned(),
            name: "Mock Dormant Backend".to_owned(),
            version: "1.0.0".to_owned(),
            description: "Tests dormant lifecycle, lazy wake, and dry_run options.".to_owned(),
            layer: 1,
            fenced_languages: vec!["mock-ps".to_owned()],
            panel_title: None,
            permissions: vec!["doc.read".to_owned(), "doc.write_tx".to_owned()],
            limits: ExecutionLimits::default(),
        }
    }

    fn is_warm(&self) -> bool {
        self.warm.load(Ordering::Acquire)
    }

    fn wake(&self) -> Result<(), SandboxAbort> {
        self.warm.store(true, Ordering::Release);
        self.wake_count.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn reclaim(&self) {
        self.warm.store(false, Ordering::Release);
        self.reclaim_count.fetch_add(1, Ordering::Relaxed);
    }

    fn invoke_backend(
        &self,
        _request: &PluginRequest,
        options: &TransactionalExecutionOptions,
        ctx: &SandboxContext,
    ) -> Result<PluginResponse, SandboxAbort> {
        ctx.consume_fuel(10)?;
        let label = if options.dry_run { "dry-run" } else { "commit" };
        Ok(PluginResponse {
            ui: Some(PluginUiNode::Text {
                content: format!("{}:{label}", self.kind.slug()),
                tone: UiTone::Accent,
                bold: false,
            }),
            proposals: Vec::new(),
            memory_bytes: 8192,
        })
    }
}

#[test]
fn dormant_backend_wakes_lazily_buffers_events_within_cap_and_reclaims_on_idle() {
    let ps_backend = Arc::new(MockDormantBackend::new(
        PluginBackendKind::Psychoscript,
        "ext.mock-psychoscript",
    ));
    let wasmi_backend = Arc::new(MockDormantBackend::new(
        PluginBackendKind::Wasmi,
        "ext.mock-wasmi",
    ));

    let mut host = PluginHost::new();
    let summary = host.register_dormant_backend(Arc::clone(&ps_backend) as Arc<dyn PluginBackend>);
    assert_eq!(summary.metrics.memory_bytes, 0);
    assert_eq!(
        host.lifecycle_state("ext.mock-psychoscript"),
        Some(&DormantLifecycleState::Dormant)
    );
    assert_eq!(
        host.backend_kind("ext.mock-psychoscript"),
        Some(PluginBackendKind::Psychoscript)
    );
    assert!(!ps_backend.is_warm());
    assert_eq!(ps_backend.wake_count.load(Ordering::Relaxed), 0);

    // Register reserved Wasmi slot as well.
    let _ = host.register_dormant_backend(Arc::clone(&wasmi_backend) as Arc<dyn PluginBackend>);
    assert_eq!(
        host.backend_kind("ext.mock-wasmi"),
        Some(PluginBackendKind::Wasmi)
    );
    assert_eq!(host.total_memory_bytes(), 0);

    // Queue events while dormant without waking VM.
    assert!(host.enqueue_dormant_event(
        "ext.mock-psychoscript",
        "document.opened",
        r#"{"path":"note.md","revision":1}"#,
    ));
    assert!(!ps_backend.is_warm());
    // Oversized dormant event (> 64 KiB) is dropped cleanly.
    let huge = "a".repeat(crate::plugin_contract::DORMANT_QUEUE_MAX_BYTES + 16);
    assert!(!host.enqueue_dormant_event("ext.mock-psychoscript", "document.changed", huge));

    let drained = host.drain_dormant_events("ext.mock-psychoscript");
    assert_eq!(drained.len(), 1);
    assert_eq!(drained[0].event, "document.opened");

    // First invocation wakes lazily and honors TransactionalExecutionOptions.
    let res = host
        .invoke_with_options(
            "ext.mock-psychoscript",
            PluginRequest::RenderFencedBlock {
                language: "mock-ps".to_owned(),
                body: "hello".to_owned(),
            },
            TransactionalExecutionOptions {
                dry_run: true,
                undo_group_label: Some("Preview".to_owned()),
                expected_revision: Some(Revision::new(1)),
            },
        )
        .unwrap();
    assert!(ps_backend.is_warm());
    assert_eq!(ps_backend.wake_count.load(Ordering::Relaxed), 1);
    assert_eq!(
        host.lifecycle_state("ext.mock-psychoscript"),
        Some(&DormantLifecycleState::Active)
    );
    assert!(matches!(
        res.ui,
        Some(PluginUiNode::Text { ref content, .. }) if content == "psychoscript:dry-run"
    ));

    // Reclaim idle resets memory to 0 and returns to IdleReclaimed.
    assert!(host.reclaim_idle("ext.mock-psychoscript"));
    assert!(!ps_backend.is_warm());
    assert_eq!(ps_backend.reclaim_count.load(Ordering::Relaxed), 1);
    assert_eq!(
        host.lifecycle_state("ext.mock-psychoscript"),
        Some(&DormantLifecycleState::IdleReclaimed)
    );
    assert_eq!(
        host.metrics("ext.mock-psychoscript").unwrap().memory_bytes,
        0
    );
}

#[test]
fn transaction_batch_supports_dry_run_single_atomic_undo_and_full_rollback() {
    let original = Rope::from("Hello world\nSecond line\n");
    let rev = Revision::new(4);

    let proposals = vec![
        PluginEditProposal {
            plugin_id: "ext.batch".to_owned(),
            base_revision: rev,
            summary: "Update greeting".to_owned(),
            edits: vec![TextEdit::replace(
                BufferOffset::new(0)..BufferOffset::new(5),
                "Hi",
            )],
        },
        PluginEditProposal {
            plugin_id: "ext.batch".to_owned(),
            base_revision: rev,
            summary: "Update second line".to_owned(),
            edits: vec![TextEdit::replace(
                BufferOffset::new(12)..BufferOffset::new(18),
                "2nd",
            )],
        },
    ];

    let batch = PluginTransactionBatch::from_proposals(
        "ext.batch",
        rev,
        Some("Plugin batch".to_owned()),
        &proposals,
    )
    .unwrap();

    // 1. dry_run previews combined edits without mutating original Rope or emitting a committed tx.
    let preview = batch.preview_dry_run(&original, rev).unwrap();
    assert!(preview.dry_run);
    assert_eq!(preview.edit_count, 2);
    assert!(preview.transaction.is_none());
    assert_eq!(preview.resulting_text, "Hi world\n2nd line\n");
    assert_eq!(original.to_string(), "Hello world\nSecond line\n");

    // 2. commit_or_rollback merges both proposals into ONE atomic TransactionOrigin::Plugin boundary.
    let (updated, committed) = batch.commit_or_rollback(&original, rev).unwrap();
    assert!(!committed.dry_run);
    assert_eq!(updated.to_string(), "Hi world\n2nd line\n");
    let tx = committed.transaction.expect("atomic transaction");
    assert_eq!(tx.undo_policy, UndoPolicy::Boundary);
    assert_eq!(
        tx.origin,
        TransactionOrigin::Plugin {
            plugin_id: "ext.batch".to_owned(),
        }
    );

    // 3. Stale revision rejects and rolls back without touching original Rope.
    assert!(matches!(
        batch.commit_or_rollback(&original, Revision::new(5)),
        Err(PluginHostError::StaleRevision { .. })
    ));

    // 4. Overlapping edits in a batch fail atomically (no partial mutation).
    let bad_batch = PluginTransactionBatch {
        plugin_id: "ext.batch".to_owned(),
        base_revision: rev,
        undo_group_label: None,
        edits: vec![
            TextEdit::replace(BufferOffset::new(0)..BufferOffset::new(6), "A"),
            TextEdit::replace(BufferOffset::new(4)..BufferOffset::new(10), "B"),
        ],
    };
    assert!(matches!(
        bad_batch.commit_or_rollback(&original, rev),
        Err(PluginHostError::ExecutionFailed { .. })
    ));
}

#[test]
fn payload_budget_rejects_excessive_depth_nodes_and_bytes() {
    let deep = format!("{}{}", "[".repeat(17), "]".repeat(17));
    assert!(matches!(
        validate_default_payload_budget(&deep),
        Err(PayloadBudgetError::DepthExceeded { limit: 16 })
    ));

    let too_many_nodes = format!(
        "[{}]",
        std::iter::repeat_n("0", 4096).collect::<Vec<_>>().join(",")
    );
    assert!(matches!(
        validate_default_payload_budget(&too_many_nodes),
        Err(PayloadBudgetError::NodesExceeded { limit: 4096 })
    ));

    let oversized = format!(
        "\"{}\"",
        "x".repeat(crate::plugin_contract::PAYLOAD_MAX_BYTES + 1)
    );
    assert!(matches!(
        validate_default_payload_budget(&oversized),
        Err(PayloadBudgetError::BytesExceeded { .. })
    ));

    let custom = validate_payload_budget(
        r#"{"op":"doc.read","args":{"path":"guide.md"}}"#,
        PayloadBudget::default(),
    )
    .unwrap();
    assert_eq!(custom.depth, 2);
}
