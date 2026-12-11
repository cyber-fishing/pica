#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use pica_buffer::Rope;
use pica_editor::{LeafKind, ProjectionPolicy, ViewportProjection, present_block};
use pica_markdown::{DialectFlags, SyntaxTree};
use rune::{Cx, Env, Runtime};

use super::*;

fn settle(store: &MathStore) {
    let start = Instant::now();
    while !store.is_settled() {
        store.poll();
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "math store did not settle in time"
        );
        thread::sleep(Duration::from_millis(2));
    }
    store.poll();
}

#[test]
fn direct_rasterizer_renders_complex_math_and_cjk_to_pixels() {
    for formula in [
        "x^2 + y^2 = z^2",
        r"\frac{-b \pm \sqrt{b^2 - 4ac}}{2a}",
        r"\int_0^\infty e^{-x^2}\,dx = \frac{\sqrt{\pi}}{2}",
        r"\begin{pmatrix} a & b \\ c & d \end{pmatrix}",
        r"\text{速度 } v = \frac{\Delta s}{\Delta t}",
    ] {
        let raster = rasterize_math_direct(formula, true, 18.0, [235, 235, 240, 255], 2.0)
            .expect("valid formula directly rasterizes");
        assert!(raster.width > 4.0 && raster.height > 4.0);
        assert!(raster.baseline > 0.0 && raster.baseline <= raster.height);
        assert!(raster.cost > 0);
        let (pw, ph) = raster.pixels.size();
        assert!(pw > 4 && ph > 4, "{formula} produced empty pixel buffer");
    }
}

#[test]
fn invalid_empty_oversized_and_pathological_formulas_fail_without_panicking() {
    assert_eq!(
        rasterize_math_direct("   \n\t", true, 16.0, [0, 0, 0, 255], 1.0).unwrap_err(),
        MathError::Empty
    );
    let huge = "x".repeat(MAX_SOURCE_BYTES + 1);
    assert_eq!(
        rasterize_math_direct(&huge, true, 16.0, [0, 0, 0, 255], 1.0).unwrap_err(),
        MathError::TooLong {
            len: MAX_SOURCE_BYTES + 1,
            max: MAX_SOURCE_BYTES,
        }
    );
    assert!(matches!(
        rasterize_math_direct(r"\frac{", true, 16.0, [0, 0, 0, 255], 1.0),
        Err(MathError::Parse(_))
    ));
    let nested = format!("{}x{}", r"\frac{".repeat(500), "}{1}".repeat(500));
    let _ = rasterize_math_direct(&nested, true, 16.0, [0, 0, 0, 255], 1.0);
}

#[test]
fn math_store_direct_rasterizes_and_wakes() {
    let store = MathStore::new();
    let wakes = Arc::new(AtomicUsize::new(0));
    store.install_waker({
        let wakes = Arc::clone(&wakes);
        Arc::new(move || {
            wakes.fetch_add(1, Ordering::SeqCst);
        })
    });

    let theme = WorkbenchTheme::new(false);
    let key = MathKey::for_block(r"\frac{\pi}{2}", theme, 2.0);
    assert!(matches!(store.lookup(&key), Slot::Pending));

    settle(&store);
    assert!(wakes.load(Ordering::SeqCst) >= 1, "worker must wake host");

    match store.lookup(&key) {
        Slot::Ready(raster) => {
            assert!(raster.width > 4.0);
            assert!(raster.height > 4.0);
            assert!(raster.cost > 0);
        }
        other => panic!("expected Ready math raster, got {other:?}"),
    }
}

#[test]
fn offscreen_prefetch_populates_cache_silently_without_waking_ui() {
    let store = MathStore::new();
    let wakes = Arc::new(AtomicUsize::new(0));
    store.install_waker({
        let wakes = Arc::clone(&wakes);
        Arc::new(move || {
            wakes.fetch_add(1, Ordering::SeqCst);
        })
    });

    let theme = WorkbenchTheme::new(true);
    let md = "正文 $a^2 + b^2 = c^2$ 以及 $e^{i\\pi} + 1 = 0$。\n\n$$\n\\sum_{k=1}^{n} k = \\frac{n(n+1)}{2}\n$$\n";
    let rope = Rope::from(md);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let keys = extract_math_keys_in_range(
        &rope,
        &tree,
        0..tree.top_level_count(),
        theme,
        2.0,
        MAX_WARMUP_SCAN_KEYS,
    );
    assert_eq!(keys.len(), 3);

    store.prefetch_batch(keys.clone(), MathPriority::Warmup);
    assert!(
        !store.has_visible_work(),
        "off-screen warmup must not advertise visible work"
    );
    let start = Instant::now();
    while !store.is_settled() {
        assert!(
            !store.poll(),
            "off-screen prefetch must never trigger a UI commit"
        );
        assert!(start.elapsed() < Duration::from_secs(10));
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(
        wakes.load(Ordering::SeqCst),
        0,
        "silent off-screen prefetch must not wake UI"
    );
    for key in &keys {
        assert!(
            matches!(store.lookup(key), Slot::Ready(_)),
            "scrolled-to formula must hit warm cache on frame 0"
        );
    }
}

#[test]
fn visible_lookup_promotes_queued_warmup_job_and_renders_large_batch_quickly() {
    let store = MathStore::new();
    let theme = WorkbenchTheme::new(true);
    let keys: Vec<MathKey> = (1..=60)
        .map(|i| {
            MathKey::for_inline(
                &format!(r"\sum_{{k=1}}^{{{i}}} \frac{{x^k}}{{k!}}"),
                theme,
                2.0,
            )
        })
        .collect();
    let start = Instant::now();
    store.prefetch_batch(keys.clone(), MathPriority::Warmup);
    // Simulate scrolling straight to the last formula while warmup is underway.
    let target = keys.last().expect("non-empty").clone();
    let _ = store.lookup(&target);
    settle(&store);
    let elapsed = start.elapsed();
    assert!(
        matches!(store.lookup(&target), Slot::Ready(_)),
        "promoted formula must resolve Ready"
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "60 direct-rasterized formulas took unexpectedly long: {elapsed:?}"
    );
}

#[test]
fn sync_epoch_and_clear_drop_stale_entries() {
    let store = MathStore::new();
    let theme = WorkbenchTheme::new(true);
    let key = MathKey::for_block("E = mc^2", theme, 1.0);
    let _ = store.lookup(&key);
    settle(&store);
    assert!(matches!(store.lookup(&key), Slot::Ready(_)));

    store.sync_epoch(2);
    store.clear();
    assert!(matches!(store.lookup(&key), Slot::Pending));
    settle(&store);
    assert!(matches!(store.lookup(&key), Slot::Ready(_)));
}

#[test]
fn cst_extracts_block_and_inline_math_with_cjk_neighbors() {
    let md = "公式 $\\alpha + \\beta$ 与中文 $$x^2$$ 结束\n\n$$\n\\sum_{i=1}^n i\n$$\n";
    let rope = Rope::from(md);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let map = ViewportProjection::new(&rope, &tree, ProjectionPolicy::LiveWysiwyg, &[], None);

    let para = present_block(&rope, &tree, &map, 0).expect("paragraph");
    let inline = inline_math_spans(&rope, &para.leaves[0].runs);
    assert_eq!(inline.len(), 2);
    assert_eq!(rope.slice(inline[0].body.clone()), r"\alpha + \beta");
    assert!(!inline[0].display);
    assert_eq!(rope.slice(inline[1].body.clone()), "x^2");
    assert!(inline[1].display);

    let math_block = (0..tree.top_level_count())
        .filter_map(|i| present_block(&rope, &tree, &map, i))
        .find(|b| {
            b.leaves
                .first()
                .is_some_and(|l| matches!(l.kind, LeafKind::MathBlock))
        })
        .expect("math block");
    assert!(matches!(math_block.leaves[0].kind, LeafKind::MathBlock));
    let body = block_math_body(&math_block.leaves[0].runs).expect("block body");
    assert_eq!(rope.slice(body).trim(), r"\sum_{i=1}^n i");
}

#[test]
fn block_and_inline_elements_render_ready_and_error_fallbacks_in_runtime() {
    struct State {
        store: MathStore,
        source: String,
        inline: bool,
    }
    fn view(s: &State, _cx: &mut Cx<State>) -> El {
        let theme = WorkbenchTheme::new(false);
        if s.inline {
            inline_math_element(&s.store, &s.source, theme, 1.0).unwrap_or_else(|| text("pending"))
        } else {
            block_math_element(&s.store, &s.source, theme, 1.0)
        }
    }

    let store = MathStore::new();
    let theme = WorkbenchTheme::new(false);
    let _ = block_math_element(&store, r"\frac{", theme, 1.0);
    let _ = inline_math_element(&store, "x^2", theme, 1.0);
    settle(&store);

    let mut rt_err = Runtime::new(
        State {
            store: store.clone(),
            source: r"\frac{".to_owned(),
            inline: false,
        },
        view,
        (600.0, 200.0),
        Env::new(false, 1.0),
    );
    rt_err.frame(0.0);
    assert!(
        rt_err
            .elements()
            .iter()
            .any(|el| el.label.as_deref().is_some_and(|l| l.contains("error"))),
        "failed block formula exposes error fallback"
    );

    let mut rt_ok = Runtime::new(
        State {
            store,
            source: "x^2".to_owned(),
            inline: true,
        },
        view,
        (400.0, 100.0),
        Env::new(false, 1.0),
    );
    rt_ok.frame(0.0);
    assert!(
        rt_ok
            .elements()
            .iter()
            .any(|el| el.role == "img" && el.label.as_deref() == Some("x^2")),
        "ready inline math renders as an accessible img element"
    );
}

#[test]
fn poll_deferred_advances_background_rasterization_without_mid_scroll_commits() {
    let store = MathStore::new();
    let theme = WorkbenchTheme::new(false);
    let k1 = MathKey::for_inline("a^2 + b^2 = c^2", theme, 1.0);
    let k2 = MathKey::for_inline(r"\frac{1}{2}", theme, 1.0);
    assert!(matches!(store.lookup(&k1), Slot::Pending));
    assert!(matches!(store.lookup(&k2), Slot::Pending));

    // While scrolling (`allow_commit = false`), background direct rasterization
    // advances to completion, yet poll_deferred never commits (`false`).
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        assert!(
            !store.poll_deferred(false),
            "deferred poll must never commit view mid-scroll"
        );
        if store.has_deferred_ready() {
            break;
        }
        thread::sleep(Duration::from_millis(2));
    }
    assert!(
        store.has_deferred_ready(),
        "background math must become ready while deferred"
    );
    assert!(
        matches!(store.lookup(&k1), Slot::Pending) || matches!(store.lookup(&k2), Slot::Pending)
    );

    // Once scrolling settles (`allow_commit = true`), one poll promotes ready formulas.
    assert!(store.poll_deferred(true));
    settle(&store);
    assert!(matches!(store.lookup(&k1), Slot::Ready(_)));
    assert!(matches!(store.lookup(&k2), Slot::Ready(_)));
}

#[test]
fn extract_math_keys_in_range_warms_table_cells_and_outline_headings() {
    let md = "# 微分方程 $y'' + y = 0$\n\n### 均值定理 $f'(c)$\n\n| 函数 $f(x)$ | 导数 |\n| --- | --- |\n| $x^2$ | $2x$ |\n";
    let rope = Rope::from(md);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let theme = WorkbenchTheme::new(true);
    let keys = extract_math_keys_in_range(&rope, &tree, 0..tree.top_level_count(), theme, 2.0, 64);

    let sheet = crate::layout_engine::DocumentStyleSheet::resolve(
        theme,
        &pica_settings::TypographySettings::default(),
        &pica_settings::SyntaxStylesSettings::default(),
    );
    let (h1_sz, h1_col) = outline_heading_style(1, theme);
    let (h3_sz, h3_col) = outline_heading_style(3, theme);
    let h1_body_sz = sheet.inline_math_size(&LeafKind::Heading { level: 1 });
    let h3_body_sz = sheet.inline_math_size(&LeafKind::Heading { level: 3 });
    let expected = [
        MathKey::new("y'' + y = 0", false, h1_body_sz, sheet.h1.color, 2.0),
        MathKey::new("y'' + y = 0", false, h1_sz, h1_col, 2.0),
        MathKey::new("f'(c)", false, h3_body_sz, sheet.h3.color, 2.0),
        MathKey::new("f'(c)", false, h3_sz, h3_col, 2.0),
        MathKey::new(
            "f(x)",
            false,
            sheet.table_header_font.size,
            sheet.table.color,
            2.0,
        ),
        MathKey::new(
            "x^2",
            false,
            sheet.table_body_font.size,
            sheet.table.color,
            2.0,
        ),
        MathKey::new(
            "2x",
            false,
            sheet.table_body_font.size,
            sheet.table.color,
            2.0,
        ),
    ];
    for key in expected {
        assert!(
            keys.contains(&key),
            "expected pre-warm key `{}` (font_size={}, display={}) in {keys:?}",
            key.source,
            key.font_size(),
            key.display
        );
    }
}

#[test]
fn multiline_aligned_equation_preserves_uniform_glyph_scale_across_rows() {
    for env in ["aligned", "align*", "gather*"] {
        let body = if env == "gather*" {
            "v_\\pi(s) = \\mathbb{E}_\\pi[G_t \\mid S_t = s] \\\\\n\
             v_\\pi(s) = \\mathbb{E}_\\pi[R_{t+1} + \\gamma G_{t+1} \\mid S_t = s] \\\\\n\
             v_\\pi(s) = \\sum_a \\pi(a \\mid s) \\sum_{s', r} p(s', r \\mid s, a) \\left[ r + \\gamma \\mathbb{E}_\\pi[G_{t+1} \\mid S_{t+1} = s'] \\right] \\\\\n\
             v_\\pi(s) = \\sum_a \\pi(a \\mid s) \\sum_{s', r} p(s', r \\mid s, a) [r + \\gamma v_\\pi(s')], \\quad \\forall s"
        } else {
            "v_\\pi(s) &\\doteq \\mathbb{E}_\\pi[G_t \\mid S_t = s] \\\\\n\
             &= \\mathbb{E}_\\pi[R_{t+1} + \\gamma G_{t+1} \\mid S_t = s] \\\\\n\
             &= \\sum_a \\pi(a \\mid s) \\sum_{s', r} p(s', r \\mid s, a) \\left[ r + \\gamma \\mathbb{E}_\\pi[G_{t+1} \\mid S_{t+1} = s'] \\right] \\\\\n\
             &= \\sum_a \\pi(a \\mid s) \\sum_{s', r} p(s', r \\mid s, a) [r + \\gamma v_\\pi(s')], \\quad \\forall s"
        };
        let tex = format!("\\begin{{{env}}}\n{body}\n\\end{{{env}}}");
        let Ok(list) = layout_math(&tex, true, [230, 232, 238, 255]) else {
            continue;
        };
        // Collect base-level '=' (char_code == 61) or 's' (char_code == 115) scales ordered by y.
        let mut eq_by_y: Vec<(f64, f64)> = list
            .items
            .iter()
            .filter_map(|it| match it {
                DisplayItem::GlyphPath {
                    y,
                    scale,
                    char_code: 61,
                    ..
                } => Some((*y, *scale)),
                _ => None,
            })
            .collect();
        eq_by_y.sort_by(|a, b| a.0.total_cmp(&b.0));
        assert!(
            eq_by_y.len() >= 4,
            "expected '=' glyphs on all 4 rows of {env}, got {eq_by_y:?}"
        );
        let first_scale = eq_by_y[0].1;
        for (row_y, sc) in &eq_by_y {
            assert!(
                (*sc - first_scale).abs() < 1e-4,
                "row glyph scale drifted in {env} at y={row_y:.3}: expected {first_scale}, got {sc} (all: {eq_by_y:?})"
            );
        }
    }
}

#[test]
fn system_font_resolver_is_shared_across_worker_threads() {
    let main_ptr = Arc::as_ptr(shared_system_fonts()) as usize;
    let handles: Vec<_> = (0..4)
        .map(|_| std::thread::spawn(|| Arc::as_ptr(shared_system_fonts()) as usize))
        .collect();
    for handle in handles {
        assert_eq!(handle.join().unwrap(), main_ptr);
    }
}

#[test]
fn immediate_math_raster_accounts_into_shared_budget_and_enforces_fair_eviction() {
    let budget = RichIslandMemoryBudget::new(16 * 1024 * 1024);
    let store = MathStore::with_budget(&budget);
    let theme = WorkbenchTheme::new(false);

    let k1 = MathKey::new("E = mc^2", false, 16.0, theme.ink, 2.0);
    let k2 = MathKey::new("\\frac{a+b}{c+d}", true, 18.0, theme.ink, 2.0);
    let k_invalid = MathKey::new("\\definitelyNotATexCmd{", false, 16.0, theme.ink, 2.0);

    // Immediate-only path must record resident bytes into the shared budget immediately
    // without any async completion or poll_deferred call.
    assert!(matches!(store.lookup_immediate(&k1), Slot::Ready(_)));
    let r1 = store.resident_bytes();
    assert!(r1 > 0);
    assert_eq!(budget.snapshot().math_bytes, r1);
    assert!(!store.poll_deferred(true));
    assert_eq!(budget.snapshot().math_bytes, r1);

    // Repeat lookup must not double-count.
    assert!(matches!(store.lookup_immediate(&k1), Slot::Ready(_)));
    assert_eq!(store.resident_bytes(), r1);
    assert_eq!(budget.snapshot().math_bytes, r1);

    // Failed immediate slot adds zero cost and keeps exact parity.
    let _ = store.lookup_immediate(&k_invalid);
    assert_eq!(store.resident_bytes(), r1);
    assert_eq!(budget.snapshot().math_bytes, r1);

    // Interleaving immediate + async lookup keeps budget invariant across commit, trim, clear.
    assert!(matches!(store.lookup(&k2), Slot::Pending));
    settle(&store);
    assert!(matches!(store.lookup(&k2), Slot::Ready(_)));
    let r_both = store.resident_bytes();
    assert!(r_both > r1);
    assert_eq!(budget.snapshot().math_bytes, r_both);

    let _ = store.trim_to_bytes(r1);
    assert_eq!(budget.snapshot().math_bytes, store.resident_bytes());
    assert!(store.resident_bytes() <= r1);

    store.clear();
    assert_eq!(store.resident_bytes(), 0);
    assert_eq!(budget.snapshot().math_bytes, 0);

    // Cross-island fair eviction: immediate math pushing combined bytes past hub limit
    // triggers eviction on next poll without needing any unrelated async math job.
    let probe_mermaid = crate::rich_islands::MermaidStore::new();
    let _ = probe_mermaid.render_card("probe", "flowchart LR\n  A --> B", theme, 640.0);
    let probe_start = Instant::now();
    while !probe_mermaid.is_settled() {
        let _ = probe_mermaid.poll();
        assert!(probe_start.elapsed() < Duration::from_secs(10));
        thread::sleep(Duration::from_millis(2));
    }
    let _ = probe_mermaid.poll();
    let one_mermaid_bytes = probe_mermaid.resident_bytes();
    assert!(one_mermaid_bytes > 0);

    let hub = crate::rich_islands::RichIslandHub::with_budget_for_test(
        one_mermaid_bytes.saturating_add(1024),
    );
    let _ = hub
        .mermaid
        .render_card("m1", "flowchart LR\n  A --> B", theme, 640.0);
    let start = Instant::now();
    while !hub.mermaid.is_settled() {
        hub.poll(1.0);
        assert!(start.elapsed() < Duration::from_secs(10));
        thread::sleep(Duration::from_millis(2));
    }
    hub.poll(1.0);
    let mermaid_before = hub.mermaid.resident_bytes();
    assert_eq!(mermaid_before, one_mermaid_bytes);

    // Insert immediate math formulas until combined budget exceeds the ceiling.
    for i in 0..8 {
        let k = MathKey::new(
            &format!("\\sum_{{k=1}}^{{{}}} \\frac{{x^k}}{{k!}} + {i}", i + 10),
            true,
            22.0,
            theme.ink,
            2.0,
        );
        assert!(matches!(hub.math.lookup_immediate(&k), Slot::Ready(_)));
        assert_eq!(hub.budget.snapshot().math_bytes, hub.math.resident_bytes());
    }
    assert!(
        hub.budget.over_budget_bytes() > 0,
        "immediate math bytes must visibly push hub over shared budget"
    );
    let _ = hub.poll(1.0);
    assert_eq!(hub.budget.snapshot().math_bytes, hub.math.resident_bytes());
    assert_eq!(
        hub.mermaid.resident_bytes(),
        0,
        "shared budget enforcement must fairly evict Mermaid when immediate math overflows"
    );
    assert!(
        hub.budget.total_bytes() <= hub.budget.limit_bytes(),
        "shared budget must stay within ceiling after enforcement: {:?}",
        hub.budget.snapshot()
    );
}

#[test]
fn floating_preview_ready_pending_and_failed_never_collapse_under_shrink_to_fit() {
    enum PreviewCase {
        ReadyUnnumbered,
        PendingNumbered,
        Failed,
    }
    struct State {
        store: MathStore,
        case: PreviewCase,
    }
    fn view(s: &State, _cx: &mut Cx<State>) -> El {
        let theme = WorkbenchTheme::new(true);
        let sheet = crate::layout_engine::DocumentStyleSheet::resolve(
            theme,
            &pica_settings::TypographySettings::default(),
            &pica_settings::SyntaxStylesSettings::default(),
        );
        let inner = match s.case {
            PreviewCase::ReadyUnnumbered => block_math_preview_immediate(
                &s.store,
                r"A_t \doteq \arg\max_a \left[ Q_t(a) + c \sqrt{\frac{\ln t}{N_t(a)}} \right]",
                theme,
                &sheet,
                1.0,
                None,
                Some(638.0),
            ),
            PreviewCase::PendingNumbered => block_math_floating_preview_from_slot(
                Slot::Pending,
                r"\sum_{i=1}^n x_i^2",
                theme,
                &sheet,
                Some("(3)"),
                Some(638.0),
            ),
            PreviewCase::Failed => block_math_floating_preview_from_slot(
                Slot::Failed(Arc::from("unexpected end of input")),
                r"\frac{",
                theme,
                &sheet,
                None,
                Some(638.0),
            ),
        };
        // Mount inside a shrink-to-fit card (only `max_w`, no explicit `w`) matching `anchored_fit`.
        col()
            .w_full()
            .h_full()
            .items_start()
            .child(col().key("shrink-card").max_w(640.0).child(inner))
    }

    let store = MathStore::new();
    for (label, case, min_w) in [
        ("ready-unnumbered", PreviewCase::ReadyUnnumbered, 120.0),
        ("pending-numbered", PreviewCase::PendingNumbered, 120.0),
        ("failed", PreviewCase::Failed, 180.0),
    ] {
        let mut rt = Runtime::new(
            State {
                store: store.clone(),
                case,
            },
            view,
            (800.0, 240.0),
            Env::new(true, 1.0),
        );
        rt.frame(0.0);
        let els = rt.elements();
        let card = els
            .iter()
            .find(|e| e.key.as_deref() == Some("shrink-card"))
            .unwrap_or_else(|| panic!("missing shrink-card for {label}"));
        assert!(
            card.rect[2] >= min_w && card.rect[3] >= 24.0,
            "{label} floating preview collapsed under shrink-to-fit: {:?}",
            card.rect
        );
        if label == "ready-unnumbered" {
            let px = els
                .iter()
                .find(|e| e.key.as_deref() == Some("math-raster-px"))
                .expect("math-raster-px must mount");
            assert!(
                px.rect[2] >= 100.0 && px.visible[2] >= 100.0 && px.rect[3] >= 16.0,
                "unnumbered floating preview raster must be wide and visible: rect={:?}, vis={:?}",
                px.rect,
                px.visible
            );
        }
    }
}
