//! Automated headless performance regression suite for `pica-ui`.
//!
//! Runs on every `cargo test` / `./scripts/check.sh` invocation using Rune's
//! built-in deterministic perf counters (`rt.stats`, `rt.live_only_events()`,
//! `rt.live_only_warnings()`, `rt.paint_keep_mismatches()`) plus CI-safe
//! complexity & throughput guardrails so performance regressions are caught
//! automatically without flaking on loaded machines.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::time::Instant;

use pica_buffer::Rope;
use pica_editor::ProjectionPolicy;
use pica_markdown::{DialectFlags, SyntaxTree};
use pica_settings::{SyntaxStylesSettings, TypographySettings};
use rune::{Env, Key, KeyEvent, Mods, Runtime};
use tempfile::TempDir;

use crate::layout_audit::{audit_runtime, settle_math_and_layout};
use crate::layout_engine::DocumentStyleSheet;
use crate::rich_islands::math::{
    MathPriority, MathStore, extract_math_keys_with_sheet, rasterize_math_direct,
};
use crate::state::{MAIN_WINDOW_KEY, WorkbenchState};
use crate::theme::WorkbenchTheme;

/// Builds a realistic ~40,000-character (~260+ top-level block) CJK + English
/// Markdown document exercising headings, inline math, bold/italic/code, tables,
/// quotes, code blocks, and display formulas.
pub(crate) fn build_large_40k_markdown() -> String {
    let mut md = String::with_capacity(64 * 1024);
    md.push_str("# 大型 4 万字技术手册性能测试\n\n");
    for section in 0..55 {
        md.push_str(&format!(
            "## 第 {} 章 渲染管线与增量缓存 $\\tau_{{{}}} = \\frac{{1}}{{{}}}$\n\n",
            section + 1,
            section + 1,
            section + 2
        ));
        md.push_str(&format!(
            "第 {} 节讨论 **零重建拖动**、`El::virtual_rows` 虚拟滚动以及增量 CST 解析。在 40,000 字规模下，单帧布局节点数与重排文本量必须与可视窗口高度成正比而非文档总长度，并同时正确渲染行内公式 $\\sum_{{k=1}}^{{{}}} k = \\frac{{{}(n+1)}}{{2}}$ 与中文标点换行。\n\n",
            section + 1,
            section + 4,
            section + 1
        ));
        md.push_str(&format!(
            "补充段落（第 {} 节）：我们在主线程上严格避免磁盘 I/O 与全量文档重排，使用 `Live<f32>` 与 `tx.live_only()` 保证侧边栏和大纲栏拖动达到原生刷新率，同时用 `memo` 跳过未变更块的重建。Every block carries stable keys so Rune preserves scroll anchors and paint caches across edits.\n\n",
            section + 1
        ));
        if section % 9 == 0 {
            md.push_str(
                "| 阶段 | 复杂度 | 状态 |\n| --- | :---: | --- |\n| 虚拟滚动 | $O(V)$ | **已启用** |\n| 增量解析 | $O(\\log N)$ | 就绪 |\n\n",
            );
        } else if section % 7 == 0 {
            md.push_str(
                "```rust\nfn frame_budget_ok(ms: f64) -> bool {\n    ms < 8.33\n}\n```\n\n",
            );
        } else if section % 5 == 0 {
            md.push_str(
                "> 性能守恒定律：静止时零重绘，拖动时零 `view()` 重建，滚动时只挂载可视行。\n\n",
            );
        }
    }
    md
}

fn open_live_runtime(content: &str, size: (f32, f32)) -> (TempDir, Runtime<WorkbenchState>) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("workspace");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("perf.md"), content).unwrap();

    let mut state = WorkbenchState::open_unwatched_for_tests(&root).unwrap();
    {
        let w = state.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        let all = pica_workbench::plugins::all_plugins_enabled();
        for plugin in pica_workbench::plugins::OFFICIAL_PLUGINS {
            w.settings_panel
                .set_plugin_enabled(plugin.id, all.enabled(plugin.id));
        }
        assert!(w.settings_panel.save());
    }
    state.open_markdown("perf.md").unwrap();
    {
        use crate::state::WindowHost as _;
        let _ = state.route(MAIN_WINDOW_KEY, |w| {
            w.set_projection(ProjectionPolicy::LiveWysiwyg);
        });
    }

    let mut rt = crate::window::app(state).headless_runtime(size, Env::new(true, 1.0));
    rt.set_paint_keep_strict(true);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    (temp, rt)
}

#[test]
fn large_40k_word_document_stays_virtualized_with_bounded_nodes_and_smooth_scroll() {
    let md = build_large_40k_markdown();
    assert!(
        md.chars().count() >= 14_000 && md.len() >= 30_000,
        "fixture should represent a large multi-ten-thousand-byte CJK/English doc (len={})",
        md.len()
    );

    let (_tmp, mut rt) = open_live_runtime(&md, (1440.0, 900.0));
    settle_math_and_layout(&mut rt);

    // Virtualization must be active and layout node count must stay strictly O(viewport).
    assert!(
        rt.find("document-virtual-blocks").is_some(),
        "large document (> 64 blocks) must render through El::virtual_rows"
    );
    let initial_nodes = rt.stats.layout_nodes;
    assert!(
        initial_nodes < 2500,
        "virtualized 40k doc layout_nodes must stay bounded (< 2500), got {initial_nodes}"
    );

    let mounted_blocks = rt
        .elements()
        .iter()
        .filter(|e| !e.exiting && e.key.as_deref().is_some_and(|k| k.starts_with("block-")))
        .count();
    assert!(
        mounted_blocks > 0 && mounted_blocks <= 60,
        "virtualized viewport must mount only O(visible) blocks (1..=60), got {mounted_blocks}"
    );

    // Scroll steadily across 20 wheel increments and verify node count, PaintKeep, and layout stay clean.
    let (sx, sy) = rt.find("document-scroll").unwrap();
    let t0 = Instant::now();
    for _ in 0..20 {
        rt.wheel(sx, sy, -260.0);
        rt.frame(1.0 / 60.0);
        assert!(
            rt.stats.layout_nodes < 2500,
            "layout_nodes grew unbounded during scroll: {}",
            rt.stats.layout_nodes
        );
    }
    let scroll_elapsed = t0.elapsed();
    assert!(
        scroll_elapsed.as_secs_f64() < 5.0,
        "20 scroll frames on 40k doc took too long even in debug: {scroll_elapsed:?}"
    );

    settle_math_and_layout(&mut rt);
    assert_eq!(rt.paint_keep_mismatches(), 0);
    assert!(
        rt.live_only_warnings().is_empty(),
        "unexpected live_only warnings: {:?}",
        rt.live_only_warnings()
    );
    audit_runtime(&rt).assert_clean("perf-40k-after-scroll");
}

#[test]
fn incremental_typing_in_40k_word_document_avoids_whole_doc_reshape() {
    let md = build_large_40k_markdown();
    let (_tmp, mut rt) = open_live_runtime(&md, (1440.0, 900.0));
    settle_math_and_layout(&mut rt);

    // Click inside the first body paragraph to place the caret & focus the editor.
    let target_leaf_key = rt
        .elements()
        .into_iter()
        .find(|e| {
            !e.exiting
                && e.key.as_deref().is_some_and(|k| k.starts_with("leaf-"))
                && e.label
                    .as_deref()
                    .is_some_and(|l| l.contains("第 1 节讨论"))
        })
        .and_then(|e| e.key)
        .expect("visible body paragraph leaf must exist");
    rt.click(&target_leaf_key);
    // Drain the two-stage pointer hit-test (`elements_at` -> `text_offset_at` -> focus/caret).
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.windows[MAIN_WINDOW_KEY].editor_focused,
        "clicking body leaf '{target_leaf_key}' must focus the editor"
    );
    assert_eq!(
        rt.presented_focus_key(),
        Some(crate::view::EDITOR_KEY),
        "Rune focus must land on the editor after clicking body leaf"
    );

    // Warm up one keystroke so revealed-source mode stabilizes, then measure 10 incremental edits.
    rt.key(KeyEvent {
        key: Key::Text("X".to_owned()),
        mods: Mods::default(),
    });
    rt.frame(1.0 / 60.0);

    let typed = ["a", "b", "c", "1", "2", "测", "试", "排", "版", "!"];
    let mut max_shaped_per_key = 0_u32;
    let t0 = Instant::now();
    for ch in typed {
        rt.key(KeyEvent {
            key: Key::Text(ch.to_owned()),
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        max_shaped_per_key = max_shaped_per_key.max(rt.stats.shaped);
        assert!(
            rt.stats.layout_nodes < 2500,
            "layout_nodes blew up during typing: {}",
            rt.stats.layout_nodes
        );
    }
    let elapsed = t0.elapsed();

    // Verify edits actually landed in the canonical Rope.
    let doc_id = rt.state.active_document().unwrap();
    let text_now = rt
        .state
        .workspace
        .document(doc_id)
        .unwrap()
        .text()
        .to_string();
    assert!(
        text_now.contains("Xabc12测试排版!"),
        "typed incremental text must land in Rope"
    );

    // `rt.stats.shaped` is the text paragraphs shaped in that single frame.
    // On a 260-block document, memo + virtualization must avoid reshaping the entire document.
    assert!(
        max_shaped_per_key < 120,
        "single incremental keystroke reshaped too many text blocks ({max_shaped_per_key} >= 120)"
    );
    assert!(
        elapsed.as_secs_f64() < 4.0,
        "10 incremental keystrokes in 40k doc took too long even in debug: {elapsed:?}"
    );
    assert_eq!(rt.paint_keep_mismatches(), 0);
}

#[test]
fn sidebar_and_outline_drag_resize_uses_zero_view_rebuilds() {
    let md = "# Resize Perf\n\n## Section A\n\nParagraph text.\n\n## Section B\n\nMore text.\n";
    let (_tmp, mut rt) = open_live_runtime(md, (1440.0, 900.0));
    settle_math_and_layout(&mut rt);

    // Disable debug live_only self-check while counting exact rebuilds (per Rune FrameStats docs).
    rt.check_live_only(false);

    // --- 1. Drag left sidebar resize handle across 20 move frames ---
    let (sx, sy) = rt
        .find("sidebar-resize-handle")
        .expect("sidebar-resize-handle present");
    let nav_w_before = rt
        .presented("navigation-column")
        .expect("navigation-column presented")
        .0[2];
    let rebuilds_before = rt.stats.rebuilds;
    let live_before = rt.live_only_events();

    rt.pointer_move(sx, sy);
    rt.pointer_down(sx, sy);
    rt.frame(1.0 / 60.0);
    for step in 1..=20 {
        rt.pointer_move(sx + (step as f32) * 3.0, sy);
        rt.frame(1.0 / 60.0);
    }

    let rebuilds_during_sidebar_drag = rt.stats.rebuilds - rebuilds_before;
    let live_during_sidebar_drag = rt.live_only_events() - live_before;
    let nav_w_live = rt
        .presented("navigation-column")
        .expect("navigation-column presented")
        .0[2];
    assert_eq!(
        rebuilds_during_sidebar_drag, 0,
        "dragging sidebar-resize-handle must trigger ZERO view() rebuilds (live_only path)"
    );
    assert!(
        live_during_sidebar_drag >= 20,
        "expected >= 20 live_only drag events, got {live_during_sidebar_drag}"
    );
    assert!(
        (nav_w_live - (nav_w_before + 60.0)).abs() <= 2.0,
        "live sidebar width should track pointer smoothly ({nav_w_before} + 60 -> {nav_w_live})"
    );

    rt.pointer_up(sx + 60.0, sy);
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("after-sidebar-live-drag");

    // --- 2. Drag right outline resize handle across 20 move frames ---
    let (ox, oy) = rt
        .find("outline-resize-handle")
        .expect("outline-resize-handle present");
    let out_w_before = rt
        .presented("outline-inspector")
        .expect("outline-inspector presented")
        .0[2];
    let rebuilds_before_out = rt.stats.rebuilds;
    let live_before_out = rt.live_only_events();

    rt.pointer_move(ox, oy);
    rt.pointer_down(ox, oy);
    rt.frame(1.0 / 60.0);
    for step in 1..=20 {
        rt.pointer_move(ox - (step as f32) * 3.0, oy);
        rt.frame(1.0 / 60.0);
    }

    let rebuilds_during_outline_drag = rt.stats.rebuilds - rebuilds_before_out;
    let live_during_outline_drag = rt.live_only_events() - live_before_out;
    let out_w_live = rt
        .presented("outline-inspector")
        .expect("outline-inspector presented")
        .0[2];
    assert_eq!(
        rebuilds_during_outline_drag, 0,
        "dragging outline-resize-handle must trigger ZERO view() rebuilds (live_only path)"
    );
    assert!(
        live_during_outline_drag >= 20,
        "expected >= 20 live_only outline drag events, got {live_during_outline_drag}"
    );
    assert!(
        (out_w_live - (out_w_before + 60.0)).abs() <= 2.0,
        "live outline width should track pointer smoothly ({out_w_before} + 60 -> {out_w_live})"
    );

    rt.pointer_up(ox - 60.0, oy);
    rt.frame(1.0 / 60.0);
    audit_runtime(&rt).assert_clean("after-outline-live-drag");

    // Verify strict live_only correctness check produces zero stale-view warnings.
    rt.check_live_only(true);
    let (sx2, sy2) = rt.find("sidebar-resize-handle").unwrap();
    rt.pointer_move(sx2, sy2);
    rt.pointer_down(sx2, sy2);
    rt.frame(0.30); // cross Rune's 0.25s self-check threshold
    rt.pointer_move(sx2 - 12.0, sy2);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(sx2 - 12.0, sy2);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.live_only_warnings().is_empty(),
        "sidebar live_only drag produced stale-view warnings: {:?}",
        rt.live_only_warnings()
    );
}

#[test]
fn settled_workbench_has_zero_idle_redraw_spin() {
    let md = "# Idle Stability\n\nBody with $E = mc^2$ and **bold**.\n";
    let (_tmp, mut rt) = open_live_runtime(md, (1280.0, 800.0));
    settle_math_and_layout(&mut rt);

    // Step a couple of extra frames so any one-shot startup timers/layout callbacks drain.
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }

    let commits_at_rest = rt.stats.commits;
    let rebuilds_at_rest = rt.stats.rebuilds;
    let mut any_animating = false;
    for _ in 0..30 {
        let anim = rt.frame(1.0 / 60.0);
        any_animating |= anim;
    }

    assert_eq!(
        rt.stats.commits,
        commits_at_rest,
        "at-rest workbench committed {} spurious frames across 30 idle steps",
        rt.stats.commits - commits_at_rest
    );
    assert_eq!(
        rt.stats.rebuilds,
        rebuilds_at_rest,
        "at-rest workbench rebuilt view {} times across 30 idle steps",
        rt.stats.rebuilds - rebuilds_at_rest
    );
    assert!(
        !any_animating,
        "at-rest headless runtime should not keep requesting animation frames"
    );
    assert!(
        !rt.state.app.islands.math.poll(),
        "settled MathStore::poll must return false"
    );
}

#[test]
fn stylesheet_resolution_and_math_cst_pipeline_meet_throughput_budgets() {
    let dark = WorkbenchTheme::new(true);
    let light = WorkbenchTheme::new(false);
    let typo = TypographySettings::default();
    let mut custom = SyntaxStylesSettings::default();
    custom.strong.color = Some("#FF6B4A".to_owned());
    custom.h1.border_left = Some(4.0);
    custom.quote.background = Some("indigo".to_owned());

    let t0 = Instant::now();
    let mut acc = 0.0_f32;
    for i in 0..500 {
        let th = if i % 2 == 0 { dark } else { light };
        let sheet = DocumentStyleSheet::resolve(th, &typo, &custom);
        acc += sheet.h1.font.line_px() + sheet.paragraph.margin_bottom;
    }
    let resolve_elapsed = t0.elapsed();
    assert!(acc > 0.0);
    assert!(
        resolve_elapsed.as_secs_f64() < 0.25,
        "500 DocumentStyleSheet::resolve calls took too long: {resolve_elapsed:?}"
    );

    // CST math extraction on a 60-formula document must be deterministic & fast.
    let mut math_doc = String::new();
    for i in 0..60 {
        math_doc.push_str(&format!(
            "## Formula {i}: $\\alpha_{{{i}}} + \\beta_{{{i}}}$\n\nBody $x_{{{i}}}^2 + y_{{{i}}}^2 = r^2$.\n\n"
        ));
    }
    let rope = Rope::from(math_doc);
    let tree = SyntaxTree::parse(&rope.reader(), DialectFlags::pica());
    let sheet = DocumentStyleSheet::resolve(dark, &typo, &custom);

    let t1 = Instant::now();
    let keys = extract_math_keys_with_sheet(
        &rope,
        &tree,
        0..tree.top_level_count(),
        dark,
        &sheet,
        1.0,
        512,
    );
    let scan_elapsed = t1.elapsed();
    assert!(
        keys.len() >= 100,
        "expected >= 100 extracted CST math keys (body + outline), got {}",
        keys.len()
    );
    assert!(
        scan_elapsed.as_secs_f64() < 0.75,
        "CST math key scan over 120 formulas took too long: {scan_elapsed:?}"
    );

    // Single-hop direct RaTeX rasterizer sanity & warm cache hit behavior.
    let t2 = Instant::now();
    let raster = rasterize_math_direct(
        "\\sum_{i=1}^n i^2 = \\frac{n(n+1)(2n+1)}{6}",
        true,
        18.0,
        [235, 238, 245, 255],
        1.0,
    )
    .expect("direct RaTeX rasterization must succeed");
    let raster_elapsed = t2.elapsed();
    assert!(raster.width > 20.0 && raster.height > 10.0);
    assert!(
        raster_elapsed.as_secs_f64() < 2.0,
        "single direct RaTeX rasterization took too long: {raster_elapsed:?}"
    );

    // Verify warm cache hits on MathStore stay O(1) without spawning work.
    let store = MathStore::new();
    let sample_keys: Vec<_> = keys.into_iter().take(4).collect();
    store.prefetch_batch(sample_keys.clone(), MathPriority::Warmup);
    let deadline = Instant::now() + std::time::Duration::from_secs(5);
    while !store.is_settled() && Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(store.is_settled());
    for key in &sample_keys {
        let slot = store.lookup(key);
        assert!(
            matches!(slot, pica_workbench::render_queue::Slot::Ready(_)),
            "prefetched math key must resolve immediately from warm cache"
        );
    }
    assert!(
        store.is_settled(),
        "warm MathStore cache hits must not schedule any background work"
    );
}

#[test]
fn rune_native_regions_perf_hud_sticky_and_png_export_audit_clean() {
    let md = "\
# Rune Native Features

$$
E = mc^2
$$

```mermaid
flowchart LR
  A[Start] --> B[End]
```

```typescript
// 12 lines to activate El::sticky_top header bar
interface Metrics {
  fps: number;
  memoHit: number;
}
function check(m: Metrics): boolean {
  const ok = m.fps >= 60;
  const hit = m.memoHit > 0.8;
  const label = \"ready\";
  console.log(label, ok, hit);
  return ok && hit;
}
```

| Col A | Col B |
| --- | --- |
| 1 | a |
| 2 | b |
| 3 | c |
| 4 | d |
| 5 | e |
| 6 | f |
";
    let (_tmp, mut rt) = open_live_runtime(md, (1440.0, 900.0));
    settle_math_and_layout(&mut rt);

    // 1. Export PNG buttons mount cleanly on both display math and Mermaid cards.
    let keys: Vec<String> = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.key)
        .collect();
    assert!(
        keys.iter().any(|k| k.starts_with("math-export-png-")),
        "block math card must expose Export PNG button: {keys:?}"
    );
    assert!(
        keys.iter()
            .any(|k| k.ends_with("-export-png") && k.starts_with("mermaid-")),
        "mermaid card must expose Export PNG button: {keys:?}"
    );
    audit_runtime(&rt).assert_clean("rune-native-features-default");

    // 2. Toggle opt-in Perf Monitor HUD on and verify clean mount + unmount.
    assert!(rt.find(crate::perf_monitor::PERF_HUD_KEY).is_none());
    rt.update(|s, tx| {
        crate::workbench_host::dispatch_command_effect(
            s,
            MAIN_WINDOW_KEY,
            crate::commands::CommandEffect::TogglePerfMonitor,
            tx,
        );
    });
    rt.frame(1.0 / 60.0);
    assert!(
        rt.find(crate::perf_monitor::PERF_HUD_KEY).is_some(),
        "TogglePerfMonitor must mount perf-monitor-hud in status bar"
    );
    audit_runtime(&rt).assert_clean("rune-native-features-perf-hud");

    rt.update(|s, tx| {
        crate::workbench_host::dispatch_command_effect(
            s,
            MAIN_WINDOW_KEY,
            crate::commands::CommandEffect::TogglePerfMonitor,
            tx,
        );
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.find(crate::perf_monitor::PERF_HUD_KEY).is_none());

    // 3. Re-render frames to exercise `rune::region_with` cache reuse and prove
    // zero debug stale-region warnings across chrome regions.
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    assert!(
        rune::memo::region_warnings().is_empty(),
        "stale rune::region_with warnings detected: {:?}",
        rune::memo::region_warnings()
    );
}

#[test]
fn issue_497_virtual_height_table_tight_overscan_and_anchor_tab_restore() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("workspace");
    fs::create_dir(&root).unwrap();
    let long_a = build_large_40k_markdown();
    let short_b = "# Second Tab\n\nShort reference note.\n";
    fs::write(root.join("long_a.md"), &long_a).unwrap();
    fs::write(root.join("short_b.md"), short_b).unwrap();

    let mut state = WorkbenchState::open_for_tests(&root).unwrap();
    let id_a = state.open_markdown("long_a.md").unwrap();
    let id_b = state.open_markdown("short_b.md").unwrap();
    {
        use crate::state::WindowHost as _;
        let _ = state.route(MAIN_WINDOW_KEY, |w| {
            w.set_projection(ProjectionPolicy::LiveWysiwyg);
        });
    }
    let slot = state.windows[MAIN_WINDOW_KEY].sub.dock.active_pane;
    let mut rt = crate::window::app(state).headless_runtime((1280.0, 820.0), Env::new(true, 1.0));
    rt.set_paint_keep_strict(true);
    rt.frame(0.0);

    // Switch to long_a.md first.
    rt.update(|s, tx| {
        crate::workbench_host::activate_pane_tab(
            s,
            MAIN_WINDOW_KEY,
            slot,
            &crate::dock::PaneTab::Document(id_a),
            tx,
        );
    });
    for _ in 0..6 {
        rt.frame(1.0 / 60.0);
    }

    // 1. Tight overscan mounts bounded O(viewport) blocks AND records real heights in VirtualHeightTable.
    let mounted_blocks = rt
        .elements()
        .iter()
        .filter(|e| !e.exiting && e.key.as_deref().is_some_and(|k| k.starts_with("block-")))
        .count();
    assert!(
        mounted_blocks > 0 && mounted_blocks <= 45,
        "tightened virtual_overscan(0.6, 0.3) should mount <= 45 blocks, got {mounted_blocks}"
    );
    let measured_initial = rt.state.windows[MAIN_WINDOW_KEY]
        .virtual_height_table
        .borrow()
        .measured_count(id_a);
    assert!(
        measured_initial >= mounted_blocks.min(8),
        "on_layout_any must populate VirtualHeightTable with zero view rebuilds (measured={measured_initial}, mounted={mounted_blocks})"
    );
    assert!(
        rt.live_only_warnings().is_empty(),
        "VirtualHeightTable on_layout_any must not emit live_only warnings: {:?}",
        rt.live_only_warnings()
    );

    // 2. Scroll down into the middle of long_a.md and capture its scroll position.
    let (sx, sy) = rt.find("document-scroll").unwrap();
    for _ in 0..14 {
        rt.wheel(sx, sy, -300.0);
        rt.frame(1.0 / 60.0);
    }
    for _ in 0..24 {
        rt.frame(1.0 / 60.0);
    }
    let scroll_before_switch = rt.state.windows[MAIN_WINDOW_KEY].editor_scroll_y.get();
    assert!(
        scroll_before_switch > 400.0,
        "expected long_a.md scrolled deep (> 400px), got {scroll_before_switch}"
    );

    // 3. Switch to short_b.md (captures long_a.md's anchor via Tx::read_anchor) and verify short_b starts at top.
    rt.update(|s, tx| {
        crate::workbench_host::activate_pane_tab(
            s,
            MAIN_WINDOW_KEY,
            slot,
            &crate::dock::PaneTab::Document(id_b),
            tx,
        );
    });
    for _ in 0..6 {
        rt.frame(1.0 / 60.0);
    }
    let saved_anchor = rt.state.windows[MAIN_WINDOW_KEY]
        .sub
        .saved_doc_scroll_anchors
        .get(&(slot, id_a))
        .cloned()
        .expect("switching away from long_a.md must capture SavedDocScroll");
    assert!(
        saved_anchor.virtual_anchor.is_some(),
        "Tx::read_anchor must capture a virtual row anchor for long_a.md: {saved_anchor:?}"
    );
    assert!(
        rt.state.windows[MAIN_WINDOW_KEY].editor_scroll_y.get() < 5.0,
        "freshly visited short_b.md must start at top"
    );

    // 4. Switch back to long_a.md and verify Tx::scroll_key_to restores the exact scroll position.
    rt.update(|s, tx| {
        crate::workbench_host::activate_pane_tab(
            s,
            MAIN_WINDOW_KEY,
            slot,
            &crate::dock::PaneTab::Document(id_a),
            tx,
        );
    });
    for _ in 0..8 {
        rt.frame(1.0 / 60.0);
    }
    let scroll_after_return = rt.state.windows[MAIN_WINDOW_KEY].editor_scroll_y.get();
    assert!(
        (scroll_after_return - scroll_before_switch).abs() < 40.0,
        "returning to long_a.md must restore anchored scroll position without jumping to top (before={scroll_before_switch}, after={scroll_after_return})"
    );
    assert_eq!(rt.paint_keep_mismatches(), 0);
    assert!(rt.live_only_warnings().is_empty());
}
