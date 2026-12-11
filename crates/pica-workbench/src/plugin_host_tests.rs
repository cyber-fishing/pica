use super::*;
use pica_buffer::{Rope, SelectionSet};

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

#[test]
fn builtin_callout_card_and_doc_stats_plugins_produce_native_ui_and_proposals() {
    let mut host = PluginHost::with_builtin_samples(&PluginSettings::new());

    // 1. Custom fenced-block renderer plugin
    let card = host
        .render_fenced_block(
            "callout-card",
            "title: Architecture Rule\nsubtitle: Issue #422\nbadge: Layer 1\ntone: accent\nmetric: Watchdog = <= 500 ms\nMain thread stays 60 FPS.",
        )
        .unwrap()
        .expect("callout-card response");
    match card.ui.expect("card ui") {
        PluginUiNode::Card {
            title,
            subtitle,
            badge,
            children,
            ..
        } => {
            assert_eq!(title, "Architecture Rule");
            assert_eq!(subtitle.as_deref(), Some("Issue #422"));
            assert_eq!(badge.as_deref(), Some("Layer 1"));
            assert_eq!(children.len(), 2);
        }
        other => panic!("expected Card, got {other:?}"),
    }

    // 2. Document reading-stats sidebar panel plugin
    let snapshot = DocumentSnapshot::new(
        "notes/design.md",
        Revision::new(7),
        "# 插件架构设计\n\nPica uses a background worker pool with [WIT](https://example.com).\n\n```rust\nfn main() {}\n```\n",
    );
    let stats = host
        .render_panel(SAMPLE_DOC_STATS_ID, snapshot.clone())
        .unwrap();
    assert!(matches!(stats.ui, Some(PluginUiNode::Card { .. })));

    // Action emits a version-checked TransactionOrigin::Plugin proposal.
    let action_res = host
        .invoke(
            SAMPLE_DOC_STATS_ID,
            PluginRequest::Action {
                action: "insert_reading_time".to_owned(),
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
            plugin_id: SAMPLE_DOC_STATS_ID.to_owned(),
        }
    );
    let rope = Rope::from(snapshot.text.as_ref());
    let (updated, _) = tx
        .apply(&rope, &SelectionSet::caret(BufferOffset::new(0)))
        .unwrap();
    assert!(updated.to_string().starts_with("> Reading time:"));

    // Disabling immediately frees resident memory.
    assert!(host.set_enabled(SAMPLE_DOC_STATS_ID, false).unwrap());
    let m = host.metrics(SAMPLE_DOC_STATS_ID).unwrap().clone();
    assert_eq!(m.memory_bytes, 0);
    assert_eq!(m.status, PluginRuntimeStatus::Disabled);
}

#[test]
fn infinite_loop_watchdog_aborts_within_500ms_and_auto_pauses_after_3_strikes() {
    let mut host = PluginHost::with_builtin_samples(&PluginSettings::new());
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
        .render_fenced_block("callout-card", "title: Still Fast\n60 FPS intact.")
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
    let mut host = PluginHost::with_builtin_samples(&PluginSettings::new());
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
            .render_panel(SAMPLE_DOC_STATS_ID, snapshot.clone())
            .unwrap();
        assert!(res.ui.is_some());
    }
    let total = bench_start.elapsed();
    let throughput = (iterations as f64) / total.as_secs_f64();
    let m = host.metrics(SAMPLE_DOC_STATS_ID).unwrap().clone();
    assert!(m.load_ms < TARGET_LOAD_MS);
    assert!(m.p95_call_ms < CALL_WARNING_MS);
    assert!(m.memory_bytes < 1024 * 1024);

    // 3. Callout card fenced-block throughput.
    let card_start = Instant::now();
    for _ in 0..iterations {
        let res = host
            .render_fenced_block(
                "callout-card",
                "title: Bench\nbadge: L1\nmetric: FPS = 60\nFast native Rune UI.",
            )
            .unwrap();
        assert!(res.is_some());
    }
    let card_m = host.metrics(SAMPLE_CALLOUT_CARD_ID).unwrap().clone();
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
