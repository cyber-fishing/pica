#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use rune::{Cx, Env, Runtime};

use super::*;
use crate::test_support::wait_until;

fn settle_store(store: &MermaidStore) {
    wait_until(15, 5, "MermaidStore settle", || {
        store.poll();
        store.is_settled()
    });
    store.poll();
}

#[test]
fn language_detector_matches_mermaid_case_insensitively() {
    assert!(is_mermaid_language("mermaid"));
    assert!(is_mermaid_language("Mermaid title=\"Flow\""));
    assert!(is_mermaid_language("  MERMAID  "));
    assert!(!is_mermaid_language("rust"));
    assert!(!is_mermaid_language(""));
}

#[test]
fn renders_multiple_mermaid_families_asynchronously_and_caches_ready_status() {
    let store = MermaidStore::new();
    let wakes = Arc::new(AtomicUsize::new(0));
    store.install_waker({
        let wakes = Arc::clone(&wakes);
        Arc::new(move || {
            wakes.fetch_add(1, Ordering::SeqCst);
        })
    });
    let theme = WorkbenchTheme::new(false);
    let samples = [
        "flowchart TD\n  A[开始] --> B[结束 🙂]",
        "sequenceDiagram\n  Alice->>Bob: 你好\n  Bob-->>Alice: 收到",
        "stateDiagram-v2\n  [*] --> Active\n  Active --> [*]",
        "pie title Languages\n  \"Rust\" : 70\n  \"Other\" : 30",
    ];
    for (idx, src) in samples.iter().enumerate() {
        let _el = store.render_card(&format!("m-{idx}"), src, theme, 640.0);
    }
    settle_store(&store);
    assert!(wakes.load(Ordering::SeqCst) >= 1);
    for (idx, src) in samples.iter().enumerate() {
        assert!(
            matches!(
                store.cached_status(src, theme, 640.0),
                Some(MermaidStatus::Ready { .. })
            ),
            "expected Ready for sample {idx}: {src}"
        );
    }
    for src in samples {
        let LookupResult::Ready(diagram) = store.lookup_or_schedule(src, src, theme) else {
            panic!("cache miss {src}");
        };
        assert!(
            matches!(diagram.artwork, native::Artwork::Native(_)),
            "unexpected bitmap for {src}"
        );
    }
    assert_eq!(store.cached_len(), samples.len());
    assert!(store.resident_bytes() > 0);
}

#[test]
fn invalid_empty_and_oversized_sources_produce_error_fallback_cards() {
    let store = MermaidStore::new();
    let theme = WorkbenchTheme::new(true);

    let _ = store.render_card("bad", "notARealDiagram\n  a --> b", theme, 640.0);
    settle_store(&store);
    assert!(matches!(
        store.cached_status("notARealDiagram\n  a --> b", theme, 640.0),
        Some(MermaidStatus::Failed(msg)) if msg.contains("unsupported")
    ));

    let _ = store.render_card("empty", "   \n  ", theme, 640.0);
    assert!(matches!(
        store.cached_status("   \n  ", theme, 640.0),
        Some(MermaidStatus::Failed(_))
    ));

    let huge = format!(
        "flowchart TD\n{}",
        "  A --> B\n".repeat(MAX_SOURCE_BYTES / 8)
    );
    assert!(huge.len() > MAX_SOURCE_BYTES);
    let _ = store.render_card("huge", &huge, theme, 640.0);
    assert!(matches!(
        store.cached_status(&huge, theme, 640.0),
        Some(MermaidStatus::Failed(msg)) if msg.contains("maximum supported size")
    ));
}

#[test]
fn sync_epoch_and_clear_evict_cached_outcomes() {
    let store = MermaidStore::new();
    let theme = WorkbenchTheme::new(false);
    let src = "flowchart LR\n  A --> B";
    let _ = store.render_card("m", src, theme, 640.0);
    settle_store(&store);
    assert_eq!(store.cached_len(), 1);
    store.sync_epoch(5);
    assert_eq!(store.cached_len(), 0);
    assert_eq!(store.resident_bytes(), 0);
    let _ = store.render_card("m", src, theme, 640.0);
    settle_store(&store);
    assert_eq!(store.cached_len(), 1);
    store.clear();
    assert_eq!(store.cached_len(), 0);
    assert_eq!(store.resident_bytes(), 0);
}

#[test]
fn wide_mermaid_diagram_mounts_zoom_pan_controls_in_headless_runtime() {
    struct App {
        store: MermaidStore,
        zooms: MermaidZoomMap,
        source: String,
    }
    fn view(s: &App, _cx: &mut Cx<App>) -> El {
        s.store.render_zoomable_card(
            "wide-flow",
            &s.source,
            WorkbenchTheme::new(false),
            320.0,
            s.zooms.get("wide-flow"),
            |app: &mut App| app.zooms.get_mut("wide-flow"),
            None::<fn(&mut App, &mut Tx)>,
            None::<fn(&mut App, &mut Tx)>,
        )
    }

    let wide_src = "flowchart LR\n  A[Stage One Long Title] --> B[Stage Two Long Title] --> C[Stage Three Long Title] --> D[Stage Four Long Title] --> E[Stage Five Long Title]";
    let mut rt = Runtime::new(
        App {
            store: MermaidStore::new(),
            zooms: MermaidZoomMap::new(),
            source: wide_src.to_owned(),
        },
        view,
        (400.0, 400.0),
        Env::new(false, 1.0),
    );
    // First frame enqueues off-thread work and mounts the lightweight placeholder.
    rt.frame(0.0);
    settle_store(&rt.state.store);
    rt.invalidate();
    rt.frame(1.0 / 60.0);
    let elements = rt.elements();
    assert!(
        elements
            .iter()
            .any(|el| el.label.as_deref() == Some(tr("mermaid.zoom_in").as_ref())),
        "wide diagram mounts interactive ZoomPan toolbar controls once settled"
    );
    rt.click("wide-flow-zoom-in");
    rt.frame(2.0 / 60.0);
    let zoom = rt.state.zooms.get("wide-flow").unwrap();
    assert!((zoom.scale() - zoom.geom().fit_scale() * ZOOM_STEP).abs() < 0.01);
    rt.click("wide-flow-actual-size");
    rt.frame(3.0 / 60.0);
    assert_eq!(rt.state.zooms.get("wide-flow").unwrap().scale(), 1.);
    rt.click("wide-flow-fit");
    rt.frame(4.0 / 60.0);
    assert!(rt.state.zooms.get("wide-flow").unwrap().fitted());
}

#[test]
fn complex_mermaid_batch_does_not_block_main_thread_view_pass() {
    let store = MermaidStore::new();
    let theme = WorkbenchTheme::new(false);
    let diagrams: Vec<String> = (0..12)
        .map(|i| {
            format!(
                "flowchart TD\n  S{i}[Start {i}] --> A{i}[Parse] --> B{i}[Layout]\n  B{i} --> C{i}[Paint]\n  B{i} --> D{i}[Cache]\n  C{i} --> E{i}[Done]\n  D{i} --> E{i}"
            )
        })
        .collect();

    // Enqueueing 12 complex diagrams during a scroll frame must stay non-blocking.
    let t0 = Instant::now();
    for (idx, src) in diagrams.iter().enumerate() {
        let _ = store.render_card(&format!("batch-{idx}"), src, theme, 640.0);
    }
    let main_thread_elapsed = t0.elapsed();
    assert!(
        main_thread_elapsed < Duration::from_millis(50),
        "main-thread Mermaid scheduling took too long: {main_thread_elapsed:?}"
    );

    // Background workers complete all diagrams and populate the bounded cache.
    settle_store(&store);
    assert_eq!(store.cached_len(), diagrams.len());
}

#[test]
fn clear_while_in_flight_allows_same_key_rerender_to_settle_and_wake() {
    let budget = RichIslandMemoryBudget::new(16 * 1024 * 1024);
    let store = MermaidStore::with_budget(&budget);
    let wakes = Arc::new(AtomicUsize::new(0));
    store.install_waker({
        let wakes = Arc::clone(&wakes);
        Arc::new(move || {
            wakes.fetch_add(1, Ordering::SeqCst);
        })
    });

    let theme = WorkbenchTheme::new(false);
    let src = "flowchart LR\n  A[Alpha] --> B[Beta] --> C[Gamma]";

    // Deterministically simulate an active generation-G worker currently in flight for `key`.
    let stale_gen = {
        let mut inner = lock(&store.shared.inner);
        let stale_gen = inner.generation;
        let key = MermaidKey::new(src.trim(), theme, inner.epoch);
        inner.in_flight.insert((stale_gen, key));
        stale_gen
    };

    // Calling clear() bumps generation to G+1 while leaving old (G, key) in flight.
    store.clear();
    assert_eq!(
        store.cached_status(src, theme, 640.0),
        None,
        "stale-generation in-flight job must not falsely report Pending after clear()"
    );

    // Immediately requesting the exact same source/theme/width must enqueue a G+1 job.
    let _ = store.render_card("same-key", src, theme, 640.0);
    assert_eq!(
        store.cached_status(src, theme, 640.0),
        Some(MermaidStatus::Pending)
    );

    // Wait for the real G+1 worker to complete and commit.
    wait_until(
        10,
        2,
        "same-key rerender after clear() stuck in Pending",
        || {
            store.poll();
            matches!(
                store.cached_status(src, theme, 640.0),
                Some(MermaidStatus::Ready { .. })
            )
        },
    );
    assert!(wakes.load(Ordering::SeqCst) >= 1);
    assert_eq!(budget.snapshot().mermaid_bytes, store.resident_bytes());
    assert!(store.resident_bytes() > 0);

    // Simulate the old G worker finally draining and removing its (stale_gen, key) entry.
    {
        let mut inner = lock(&store.shared.inner);
        let key = MermaidKey::new(src.trim(), theme, inner.epoch);
        assert!(inner.in_flight.remove(&(stale_gen, key)));
    }
    assert!(store.is_settled());
    assert!(matches!(
        store.cached_status(src, theme, 640.0),
        Some(MermaidStatus::Ready { .. })
    ));
    assert_eq!(budget.snapshot().mermaid_bytes, store.resident_bytes());

    // Real concurrent multi-clear + same-key + changed-theme rerender stress check.
    let _ = store.render_card("c1", src, theme, 640.0);
    store.clear();
    let _ = store.render_card("c2", src, theme, 640.0);
    store.clear();
    let dark = WorkbenchTheme::new(true);
    let _ = store.render_card("c3", src, theme, 640.0);
    let _ = store.render_card("c4", src, dark, 480.0);
    settle_store(&store);
    assert!(matches!(
        store.cached_status(src, theme, 640.0),
        Some(MermaidStatus::Ready { .. })
    ));
    assert!(matches!(
        store.cached_status(src, dark, 480.0),
        Some(MermaidStatus::Ready { .. })
    ));
    assert_eq!(budget.snapshot().mermaid_bytes, store.resident_bytes());
}

#[test]
fn mermaid_zoom_map_lifecycle_prunes_docs_panes_offsets_and_bounds_capacity() {
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::write(dir.path().join("d1.md"), "# D1\n").unwrap();
    std::fs::write(dir.path().join("d2.md"), "# D2\n").unwrap();
    let mut ws = pica_workspace::WorkspaceSession::open(
        dir.path(),
        pica_workspace::WorkspaceConfig::default(),
    )
    .unwrap();
    let doc1 = ws.open_document(&ws.resolve("d1.md").unwrap()).unwrap();
    let doc2 = ws.open_document(&ws.resolve("d2.md").unwrap()).unwrap();
    let pane_a = ws.document_mut(doc1).unwrap().attach_pane();
    let pane_b = ws.document_mut(doc1).unwrap().attach_pane();
    let pane_c = ws.document_mut(doc2).unwrap().attach_pane();

    let mut zooms = MermaidZoomMap::new();

    // Same document split across two panes gets independent keys & zoom states.
    let _ = zooms.get_mut_for(doc1, pane_a, 42);
    let _ = zooms.get_mut_for(doc1, pane_b, 42);
    let _ = zooms.get_mut_for(doc2, pane_c, 100);
    assert_eq!(zooms.len(), 3);
    let before = zooms.interaction_epoch(doc1, 0..80);
    assert!(before > 0);
    let _ = zooms.get_mut_for(doc2, pane_c, 100);
    assert_eq!(zooms.interaction_epoch(doc1, 0..80), before);
    let _ = zooms.get_mut_for(doc1, pane_a, 42);
    assert!(zooms.interaction_epoch(doc1, 0..80) > before);
    assert_eq!(zooms.interaction_epoch(doc1, 80..160), 0);
    let k_a = MermaidZoomMap::diagram_key(doc1, pane_a, 42);
    let k_b = MermaidZoomMap::diagram_key(doc1, pane_b, 42);
    assert_ne!(k_a, k_b);
    assert!(k_a.starts_with("mermaid-"));
    assert!(zooms.get(&k_a).is_some());
    assert!(zooms.get(&k_b).is_some());

    // Closing one split pane removes only that pane's entry, preserving sibling & other docs.
    assert_eq!(zooms.remove_pane(doc1, pane_a), 1);
    assert!(zooms.get(&k_a).is_none());
    assert!(zooms.get(&k_b).is_some());
    assert_eq!(zooms.len(), 2);

    // Closing doc1 removes remaining doc1 state while leaving doc2 untouched.
    assert_eq!(zooms.remove_document(doc1), 1);
    assert!(!zooms.has_document(doc1));
    assert!(zooms.has_document(doc2));
    assert_eq!(zooms.len(), 1);

    // Offset pruning removes shifted/deleted diagram offsets for doc2.
    let _ = zooms.get_mut_for(doc2, pane_c, 250);
    assert_eq!(zooms.len(), 2);
    let live: HashSet<usize> = [250].into_iter().collect();
    assert_eq!(zooms.prune_document_offsets(doc2, &live), 1);
    assert_eq!(zooms.len(), 1);
    assert!(
        zooms
            .get(&MermaidZoomMap::diagram_key(doc2, pane_c, 250))
            .is_some()
    );

    // Capacity bound prevents unbounded retention even under synthetic churn.
    for i in 0..(MAX_ZOOM_ENTRIES + 24) {
        let _ = zooms.get_mut_for(doc2, pane_c, i + 1000);
    }
    assert!(zooms.len() <= MAX_ZOOM_ENTRIES);
}

#[test]
fn pane_resize_reuses_natural_diagram_and_recomputes_fit() {
    let store = MermaidStore::new();
    let theme = WorkbenchTheme::new(true);
    let src = "flowchart LR\n A[开始] --> B[策略网络采样] --> C[执行当前动作] --> D[目标价值] --> E[保存模型]";
    let _ = store.render_card("first", src, theme, 320.);
    settle_store(&store);
    let bytes = store.resident_bytes();
    let _ = store.render_card("second", src, theme, 2048.);
    assert!(store.is_settled());
    assert_eq!(store.cached_len(), 1);
    assert_eq!(store.resident_bytes(), bytes);
    let Some(MermaidStatus::Ready { size, wide: true }) = store.cached_status(src, theme, 320.)
    else {
        panic!("expected wide layout")
    };
    assert!(size[0] > size[1]);
    assert!(
        bytes < (size[0] * size[1] * 4.) as usize,
        "scene {bytes} should cost less than a 1x bitmap"
    );
    assert_eq!(
        store.cached_status(src, theme, 2048.),
        Some(MermaidStatus::Ready { size, wide: false })
    );
}

#[test]
fn quoted_node_breaks_survive_layout_without_rewriting_other_escapes() {
    let src = r#"flowchart TD
    A["第一行\n第二行"] --> B["say \"hello\" \\next"]"#;
    let prepared = native::flowchart_breaks(src);
    assert!(prepared.contains(r#"say \"hello\" \\next"#));
    let style = DiagramStyle::neutral(false).min_scale(1.);
    let model = try_prepare_drawing(&prepared, &style, Hover::Neighbours, style.text).unwrap();
    assert!(model.labels().any(|(_, s)| s == "第一行\n第二行"));
    let svg = model.to_svg_bare();
    assert!(native::prepare(Arc::from(prepared.as_ref()), &svg, style, style.text).is_some());
    let other = r#"sequenceDiagram
A->>B: "\n""#;
    assert_eq!(native::flowchart_breaks(other), other);
}

#[test]
fn unsupported_scene_uses_bounded_bitmap() {
    let style = DiagramStyle::neutral(false);
    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="90" height="60"><g><rect width="15" height="12"/></g></svg>"#;
    assert!(native::prepare(Arc::from(""), svg, style, style.text).is_none());
    let fallback = native::rasterize_mermaid_svg(Arc::from(""), svg, style, style.text).unwrap();
    assert!(matches!(fallback.artwork, native::Artwork::Raster(_)));
    assert_eq!(fallback.cost_bytes, 180 * 120 * 4);
}

#[test]
fn eight_distinct_plugin_architecture_diagrams_stay_cached_across_panes() {
    let markdown = include_str!("../../../../docs/plugin-architecture-design.zh-CN.md");
    let body = markdown
        .split_once("```mermaid")
        .unwrap()
        .1
        .split_once("```")
        .unwrap()
        .0
        .trim();
    let sources: Vec<_> = (0..8)
        .map(|index| body.replacen("Pica 主线程", &format!("Pica 主线程 {index}"), 1))
        .collect();
    let store = MermaidStore::new();
    let theme = WorkbenchTheme::new(false);
    for source in &sources {
        let _ = store.render_card("first", source, theme, 688.);
    }
    settle_store(&store);
    assert_eq!(store.cached_len(), sources.len());
    let bytes = store.resident_bytes();
    assert!(bytes < 2 * 1024 * 1024, "estimated scene bytes {bytes}");
    for source in &sources {
        let _ = store.render_card("second", source, theme, 420.);
    }
    assert!(store.is_settled());
    assert_eq!(store.resident_bytes(), bytes);
}

#[test]
fn hovering_mermaid_node_and_edge_lights_up_native_rune_hover_groups() {
    const SRC: &str = "flowchart LR\n  A[Start] -->|go| B[Finish]\n";
    struct State {
        store: MermaidStore,
    }
    fn view(s: &State, _: &mut Cx<State>) -> El {
        let theme = WorkbenchTheme::new(false);
        col()
            .w_full()
            .child(s.store.render_card("hover-card", SRC, theme, 640.0))
    }

    let store = MermaidStore::new();
    let theme = WorkbenchTheme::new(false);
    let _ = store.render_card("hover-card", SRC, theme, 640.0);
    settle_store(&store);

    let mut rt = Runtime::new(State { store }, view, (720.0, 480.0), Env::new(false, 1.0));
    rt.frame(0.0);

    let find = |rt: &Runtime<State>, key: &str| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("expected native rune-mermaid hover group `{key}`"))
    };
    let node_a = find(&rt, "hover:n:A");
    let r = node_a.rect;
    assert!(r[2] > 10.0 && r[3] > 10.0, "node A hover rect: {r:?}");
    rt.pointer_move(r[0] + r[2] * 0.5, r[1] + r[3] * 0.5);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        find(&rt, "hover:n:A").hover,
        1.0,
        "hovering node A must light up native rune-mermaid Hover::Neighbours group"
    );
    assert_eq!(find(&rt, "hover:n:B").hover, 0.0);

    // Leaving the diagram turns hover back off.
    rt.pointer_move(2.0, 470.0);
    for _ in 0..16 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(find(&rt, "hover:n:A").hover, 0.0);
}
