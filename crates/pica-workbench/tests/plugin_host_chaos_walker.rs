//! Randomized chaos walker for `pica-workbench`'s Layer 1 `PluginHost`.
//!
//! Exercises multi-seed lifecycles across dormant/active/reclaimed/disabled/paused
//! states with adversarial plugins, enforcing unforgiving Oracles:
//! 1. **SVG XSS / External Resource Sanitization**: obfuscated event handlers
//!    (`onload =`, `onmouseover=`, `onfocus=`, `onbegin=`), HTML-entity
//!    `&#106;avascript:`, `vbscript:`, `data:text/html`, external `href`/`xlink:href`
//!    (`https://`, `file://`), `<iframe>`, `<object>`, `<embed>`, and `<!ENTITY`
//!    MUST ALL be rejected before reaching `last_response()`.
//! 2. **Fuel & Memory Arithmetic Overflow Immunity**: extreme fuel/allocation
//!    requests (`u64::MAX`, `usize::MAX`) MUST cleanly abort without panicking
//!    or wrapping around the budget in release builds.
//! 3. **Circuit Breaker & Memory Accounting**: 3 consecutive failures/timeouts
//!    MUST auto-pause with `memory_bytes == 0` and clear `last_response()`;
//!    re-enabling clears consecutive failures and resumes healthy execution.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use pica_buffer::Revision;
use pica_workbench::plugin_host::{
    DocumentSnapshot, DormantLifecycleState, ExecutionLimits, PluginHost, PluginHostError,
    PluginRequest, PluginResponse, PluginRuntimeStatus, PluginUiNode, SandboxAbort, SandboxContext,
    SandboxPlugin, SandboxPluginManifest, UiTone,
};

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self((seed ^ 0x9191_CAFE_0001_2026) ^ env_seed_salt())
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
}

#[derive(Clone)]
enum FaultMode {
    Healthy,
    Panic,
    Timeout,
    FuelOverflow,
    MemoryOverflow,
    DeepUi,
    HostileSvg(&'static str),
}

struct ChaosPlugin {
    manifest: SandboxPluginManifest,
    mode: Arc<std::sync::Mutex<FaultMode>>,
    calls: Arc<AtomicUsize>,
}

impl ChaosPlugin {
    fn new(id: &str, limits: ExecutionLimits) -> (Self, Arc<std::sync::Mutex<FaultMode>>) {
        let mode = Arc::new(std::sync::Mutex::new(FaultMode::Healthy));
        let manifest = SandboxPluginManifest {
            id: id.to_owned(),
            name: format!("Chaos {id}"),
            version: "1.0.0".to_owned(),
            description: "Adversarial chaos plugin".to_owned(),
            layer: 1,
            fenced_languages: vec![format!("lang-{id}")],
            panel_title: Some("Chaos Panel".to_owned()),
            permissions: vec!["doc.read".to_owned(), "ui.panel".to_owned()],
            limits,
        };
        (
            Self {
                manifest,
                mode: Arc::clone(&mode),
                calls: Arc::new(AtomicUsize::new(0)),
            },
            mode,
        )
    }
}

impl SandboxPlugin for ChaosPlugin {
    fn manifest(&self) -> SandboxPluginManifest {
        self.manifest.clone()
    }

    fn handle(
        &self,
        _request: &PluginRequest,
        ctx: &SandboxContext,
    ) -> Result<PluginResponse, SandboxAbort> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let mode = self.mode.lock().unwrap().clone();
        match mode {
            FaultMode::Healthy => {
                ctx.consume_fuel(10)?;
                ctx.track_allocation(128)?;
                Ok(PluginResponse {
                    ui: Some(PluginUiNode::Card {
                        title: "OK 你好".to_owned(),
                        subtitle: None,
                        badge: Some("safe".to_owned()),
                        tone: UiTone::Success,
                        children: vec![PluginUiNode::Svg {
                            width: 16,
                            height: 16,
                            markup: "<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" viewBox=\"0 0 16 16\"><defs><linearGradient id=\"g1\"><stop offset=\"0%\" stop-color=\"#fff\"/></linearGradient></defs><circle cx=\"8\" cy=\"8\" r=\"6\" fill=\"url(#g1)\"/><use xlink:href=\"#g1\"/><text>one = 1</text></svg>".to_owned(),
                        }],
                    }),
                    proposals: Vec::new(),
                    memory_bytes: 256,
                })
            }
            FaultMode::Panic => panic!("intentional sandbox panic"),
            FaultMode::Timeout => {
                std::thread::sleep(Duration::from_millis(60));
                ctx.consume_fuel(1)?;
                Ok(PluginResponse::default())
            }
            FaultMode::FuelOverflow => {
                // Consume small fuel first, then attempt u64::MAX wrap-around!
                ctx.consume_fuel(5)?;
                ctx.consume_fuel(u64::MAX)?;
                Ok(PluginResponse::default())
            }
            FaultMode::MemoryOverflow => {
                // Allocate small chunk first, then attempt usize::MAX wrap-around!
                ctx.track_allocation(64)?;
                ctx.track_allocation(usize::MAX)?;
                Ok(PluginResponse::default())
            }
            FaultMode::DeepUi => {
                let mut node = PluginUiNode::Text {
                    content: "leaf".to_owned(),
                    tone: UiTone::Default,
                    bold: false,
                };
                for _ in 0..20 {
                    node = PluginUiNode::Row {
                        children: vec![node],
                    };
                }
                Ok(PluginResponse {
                    ui: Some(node),
                    proposals: Vec::new(),
                    memory_bytes: 1024,
                })
            }
            FaultMode::HostileSvg(svg) => Ok(PluginResponse {
                ui: Some(PluginUiNode::Svg {
                    width: 32,
                    height: 32,
                    markup: svg.to_owned(),
                }),
                proposals: Vec::new(),
                memory_bytes: 256,
            }),
        }
    }
}

const HOSTILE_SVGS: &[&str] = &[
    "<svg onload = \"alert(1)\"></svg>",
    "<svg onclick\t=\"alert(2)\"></svg>",
    "<svg><rect onmouseover=\"alert(3)\"/></svg>",
    "<svg><g onfocus=\"alert(4)\"/></svg>",
    "<svg><animate onbegin=\"alert(5)\"/></svg>",
    "<svg><a href=\"&#106;avascript:alert(6)\"><rect/></a></svg>",
    "<svg><a href=\"&#x6a;avascript:alert(7)\"><rect/></a></svg>",
    "<svg><a href=\"vbscript:msgbox(8)\"><rect/></a></svg>",
    "<svg><a href=\"data:text/html,<script>x</script>\"><rect/></a></svg>",
    "<svg><use href=\"https://evil.example/payload.svg#x\"/></svg>",
    "<svg><image xlink:href=\"file:///etc/passwd\"/></svg>",
    "<!DOCTYPE svg [<!ENTITY xxe SYSTEM \"file:///etc/passwd\">]><svg>&xxe;</svg>",
    "<svg><iframe src=\"https://evil.example\"></iframe></svg>",
    "<svg><object data=\"https://evil.example\"></object></svg>",
    "<svg><embed src=\"https://evil.example\"/></svg>",
    "<svg><svg:script>alert(9)</svg:script></svg>",
    "<svg><rect fill=\"url(https://evil.example/a.svg#x)\"/></svg>",
    "<svg><rect style=\"background:url('javascript:alert(10)')\"/></svg>",
];

#[test]
fn multi_seed_plugin_host_security_overflow_and_circuit_breaker_walker() {
    let limits = ExecutionLimits {
        max_fuel: 1000,
        warning_ms: 50,
        timeout_ms: 20,
        memory_limit_bytes: 64 * 1024,
        max_consecutive_failures: 3,
    };

    // Dedicated exhaustive check of every hostile SVG payload + arithmetic overflow probes.
    for (idx, &svg) in HOSTILE_SVGS.iter().enumerate() {
        let mut host = PluginHost::new();
        let (plugin, mode) = ChaosPlugin::new("svg-audit", limits);
        host.register(plugin, true).unwrap();
        *mode.lock().unwrap() = FaultMode::HostileSvg(svg);
        let err = host
            .render_panel(
                "svg-audit",
                DocumentSnapshot::new("a.md", Revision::default(), "# hi"),
            )
            .expect_err(&format!("hostile SVG #{idx} was NOT rejected: {svg}"));
        assert!(
            matches!(err, PluginHostError::ExecutionFailed { .. }),
            "hostile SVG #{idx} returned unexpected error {err:?}"
        );
        assert!(
            host.last_response("svg-audit").is_none(),
            "hostile SVG #{idx} leaked into last_response!"
        );
    }

    // Fuel & memory integer overflow wrap-around probes!
    for (name, fault) in [
        ("fuel-overflow", FaultMode::FuelOverflow),
        ("mem-overflow", FaultMode::MemoryOverflow),
    ] {
        let mut host = PluginHost::new();
        let (plugin, mode) = ChaosPlugin::new(name, limits);
        host.register(plugin, true).unwrap();
        *mode.lock().unwrap() = fault;
        let res = host.render_panel(
            name,
            DocumentSnapshot::new("a.md", Revision::default(), "# hi"),
        );
        assert!(
            res.is_err(),
            "{name} bypassed limit check (wrapped around integer overflow!)"
        );
        // Must NOT report "plugin panicked inside sandbox worker"!
        if let Err(PluginHostError::ExecutionFailed { reason, .. }) = &res {
            assert!(
                !reason.contains("panicked"),
                "{name} caused an arithmetic overflow panic instead of clean SandboxAbort: {reason}"
            );
        }
    }

    // Multi-seed stateful PluginHost lifecycle walker.
    for seed in [0x9100_0001u64, 0x9100_0002u64] {
        let mut rng = Rng::new(seed);
        let mut host = PluginHost::new();
        let (plugin, mode) = ChaosPlugin::new("walker", limits);
        host.register(plugin, true).unwrap();

        for step in 0..45 {
            let snap = DocumentSnapshot::new(
                "note.md",
                Revision::default(),
                format!("# Step {step} 你好"),
            );
            match rng.range(10) {
                0..=3 => {
                    *mode.lock().unwrap() = FaultMode::Healthy;
                    let status = host.metrics("walker").unwrap().status.clone();
                    let res = host.render_panel("walker", snap);
                    match status {
                        PluginRuntimeStatus::Enabled => {
                            assert!(
                                res.is_ok(),
                                "seed={seed} step={step}: healthy call failed: {res:?}"
                            );
                            assert_eq!(host.metrics("walker").unwrap().consecutive_failures, 0);
                            assert!(host.last_response("walker").is_some());
                        }
                        PluginRuntimeStatus::Disabled => {
                            assert!(matches!(res, Err(PluginHostError::Disabled { .. })));
                        }
                        PluginRuntimeStatus::Paused { .. } => {
                            assert!(matches!(res, Err(PluginHostError::Paused { .. })));
                        }
                    }
                }
                4..=6 => {
                    let fault = match rng.range(5) {
                        0 => FaultMode::Panic,
                        1 => FaultMode::Timeout,
                        2 => FaultMode::DeepUi,
                        3 => FaultMode::FuelOverflow,
                        _ => FaultMode::HostileSvg(HOSTILE_SVGS[rng.range(HOSTILE_SVGS.len())]),
                    };
                    *mode.lock().unwrap() = fault;
                    let res = host.render_panel("walker", snap);
                    assert!(
                        res.is_err(),
                        "seed={seed} step={step}: fault unexpectedly succeeded"
                    );
                    let m = host.metrics("walker").unwrap();
                    if matches!(m.status, PluginRuntimeStatus::Paused { .. }) {
                        assert_eq!(m.memory_bytes, 0, "paused plugin must release memory");
                        assert!(
                            host.last_response("walker").is_none(),
                            "paused plugin must clear last_response"
                        );
                    }
                }
                7 => {
                    host.reclaim_idle("walker");
                    if matches!(
                        host.lifecycle_state("walker"),
                        Some(DormantLifecycleState::IdleReclaimed)
                    ) {
                        assert_eq!(host.metrics("walker").unwrap().memory_bytes, 0);
                        host.enqueue_dormant_event("walker", "doc.changed", "{}");
                    }
                }
                8 => {
                    host.set_enabled("walker", false).unwrap();
                    assert_eq!(host.metrics("walker").unwrap().memory_bytes, 0);
                    assert!(host.last_response("walker").is_none());
                }
                _ => {
                    host.set_enabled("walker", true).unwrap();
                    assert_eq!(host.metrics("walker").unwrap().consecutive_failures, 0);
                    assert!(matches!(
                        host.metrics("walker").unwrap().status,
                        PluginRuntimeStatus::Enabled
                    ));
                    let _ = host.drain_dormant_events("walker");
                }
            }

            // Global memory accounting invariant on every step.
            let sum: usize = host
                .summaries()
                .iter()
                .map(|s| s.metrics.memory_bytes)
                .sum();
            assert_eq!(host.total_memory_bytes(), sum);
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
