//! Automated headless performance regression suite for `pica-ui`.
//!
//! Runs on every `cargo test` / `./scripts/check.sh` invocation using Rune's
//! built-in deterministic perf counters (`rt.stats`, `rt.live_only_events()`,
//! `rt.live_only_warnings()`, `rt.paint_keep_mismatches()`) plus CI-safe
//! complexity & throughput guardrails so performance regressions are caught
//! automatically without flaking on loaded machines.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::time::Instant;

use pica_buffer::Rope;
use pica_markdown::{DialectFlags, SyntaxTree};
use pica_settings::{SyntaxStylesSettings, TypographySettings};
use rune::Key;

use crate::layout_audit::{audit_runtime, settle_math_and_layout};
use crate::layout_engine::DocumentStyleSheet;
use crate::rich_islands::math::{
    MathPriority, MathStore, extract_math_keys_with_sheet, rasterize_math_direct,
};
use crate::state::MAIN_WINDOW_KEY;
use crate::test_support::{FRAME_DT, TestRuntime, TestWorkbench, wait_until};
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

fn open_live_runtime(content: &str, size: (f32, f32)) -> TestRuntime {
    TestWorkbench::new()
        .with_file("perf.md", content)
        .unwatched()
        .enable_all_plugins()
        .open_markdown("perf.md")
        .live()
        .boot_strict(size, true)
}

#[test]
fn virtual_document_jumps_land_on_screen_through_reflow_and_edits() {
    let edge = |key| rune::KeyEvent {
        key,
        mods: crate::test_support::platform_primary_mods(),
    };
    let assert_visible = |rt: &TestRuntime| {
        let [_, top, _, height] = rt.element_rect("document-scroll");
        assert!(
            rt.has_key(crate::view::EDITOR_CARET),
            "caret row was never mounted"
        );
        let [_, y, _, line] = rt.element_rect(crate::view::EDITOR_CARET);
        assert!(
            y >= top - 1.0 && y + line <= top + height + 1.0,
            "caret {y}+{line} outside viewport {top}+{height}"
        );
        assert!(rt.keys_with_prefix("block-").len() < 80);
    };
    for suffix in ["End", "末行\n"] {
        let md = format!(
            "# Start\n\n{}{suffix}",
            "用一组中英文段落测试滚动与排版。 Scroll and reflow.\n\n".repeat(1400)
        );
        let mut rt = open_live_runtime(&md, (1096., 720.));
        let id = rt.active_doc();
        rt.focus_editor();
        rt.press(edge(Key::Down));
        rt.settle_frames(12);
        assert_eq!(rt.caret_head(id), md.len());
        assert_visible(&rt);
        rt.press_key(Key::Enter);
        rt.press_key(Key::Text("附录".into()));
        rt.settle_frames(8);
        assert!(rt.doc_text(id).ends_with("附录"));
        assert_visible(&rt);
        rt.set_viewport((808., 590.), 1.);
        rt.settle_frames(5);
        rt.press_key(Key::Left);
        rt.settle_frames(8);
        assert_visible(&rt);
        rt.press(edge(Key::Up));
        rt.settle_frames(10);
        assert_eq!(rt.caret_head(id), 0);
        assert_visible(&rt);
        assert!(rt.live_only_warnings().is_empty());
    }
}

#[test]
fn large_40k_word_document_stays_virtualized_with_bounded_nodes_and_smooth_scroll() {
    let md = build_large_40k_markdown();
    assert!(
        md.chars().count() >= 14_000 && md.len() >= 30_000,
        "fixture should represent a large multi-ten-thousand-byte CJK/English doc (len={})",
        md.len()
    );

    let mut rt = open_live_runtime(&md, (1440.0, 900.0));
    settle_math_and_layout(&mut rt);

    assert!(
        rt.find("document-virtual-blocks").is_some(),
        "large document (> 64 blocks) must render through El::virtual_rows"
    );
    assert!(
        rt.stats.layout_nodes < 2500,
        "virtualized 40k doc layout_nodes must stay bounded (< 2500), got {}",
        rt.stats.layout_nodes
    );

    let mounted_blocks = rt.keys_with_prefix("block-").len();
    assert!(
        mounted_blocks > 0 && mounted_blocks <= 60,
        "virtualized viewport must mount only O(visible) blocks (1..=60), got {mounted_blocks}"
    );

    let (sx, sy) = rt.find("document-scroll").unwrap();
    let t0 = Instant::now();
    for _ in 0..20 {
        rt.wheel(sx, sy, -260.0);
        rt.step();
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
    assert!(rt.live_only_warnings().is_empty());
    audit_runtime(&rt).assert_clean("perf-40k-after-scroll");
}

#[test]
fn incremental_typing_in_40k_word_document_avoids_whole_doc_reshape() {
    let md = build_large_40k_markdown();
    let mut rt = open_live_runtime(&md, (1440.0, 900.0));
    settle_math_and_layout(&mut rt);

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
    rt.settle_frames(2);
    assert!(rt.main_win().editor_focused);
    assert_eq!(rt.presented_focus_key(), Some(crate::view::EDITOR_KEY));

    // Warm up one keystroke so revealed-source mode stabilizes, then measure 10 incremental edits.
    rt.press_key(Key::Text("X".to_owned()));

    let typed = ["a", "b", "c", "1", "2", "测", "试", "排", "版", "!"];
    let mut max_shaped_per_key = 0_u32;
    let t0 = Instant::now();
    for ch in typed {
        rt.press_key(Key::Text(ch.to_owned()));
        max_shaped_per_key = max_shaped_per_key.max(rt.stats.shaped);
        assert!(
            rt.stats.layout_nodes < 2500,
            "layout_nodes blew up during typing: {}",
            rt.stats.layout_nodes
        );
    }
    let elapsed = t0.elapsed();

    assert!(rt.active_text().contains("Xabc12测试排版!"));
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
    let mut rt = open_live_runtime(md, (1440.0, 900.0));
    rt.open_navigation();
    settle_math_and_layout(&mut rt);

    // Disable debug live_only self-check while counting exact rebuilds (per Rune FrameStats docs).
    rt.check_live_only(false);

    // 1. Drag left sidebar resize handle across 20 move frames: zero rebuilds/commits & linear live width.
    let (sx, sy) = rt
        .find("sidebar-resize-handle")
        .expect("sidebar-resize-handle");
    let init_sidebar = rt.main_win().sub.sidebar_width;
    let nav_w_before = rt
        .presented("navigation-column")
        .expect("navigation-column")
        .0[2];
    let rebuilds_before = rt.stats.rebuilds;
    let commits_before = rt.stats.commits;
    let live_before = rt.live_only_events();

    rt.pointer_move(sx, sy);
    rt.pointer_down(sx, sy);
    rt.step();
    for step in 1..=20 {
        rt.pointer_move(sx + (step as f32) * 3.0, sy);
        rt.step();
    }

    assert_eq!(rt.stats.rebuilds - rebuilds_before, 0);
    assert_eq!(rt.stats.commits, commits_before);
    assert!(rt.live_only_events() - live_before >= 20);
    assert!((rt.main_win().sidebar_width_live.get() - (init_sidebar + 60.0)).abs() <= 1.0);
    let nav_w_live = rt
        .presented("navigation-column")
        .expect("navigation-column")
        .0[2];
    assert!((nav_w_live - (nav_w_before + 60.0)).abs() <= 2.0);

    rt.pointer_up(sx + 60.0, sy);
    rt.step();
    assert!((rt.main_win().sub.sidebar_width - (init_sidebar + 60.0)).abs() <= 1.0);
    audit_runtime(&rt).assert_clean("after-sidebar-live-drag");

    // 2. Drag right outline resize handle across 20 move frames: zero rebuilds/commits & linear live width.
    let (ox, oy) = rt
        .find("outline-resize-handle")
        .expect("outline-resize-handle");
    let init_outline = rt.main_win().outline_inspector_width;
    let out_w_before = rt
        .presented("outline-inspector")
        .expect("outline-inspector")
        .0[2];
    let rebuilds_before_out = rt.stats.rebuilds;
    let commits_before_out = rt.stats.commits;
    let live_before_out = rt.live_only_events();

    rt.pointer_move(ox, oy);
    rt.pointer_down(ox, oy);
    rt.step();
    for step in 1..=20 {
        rt.pointer_move(ox - (step as f32) * 3.0, oy);
        rt.step();
    }

    assert_eq!(rt.stats.rebuilds - rebuilds_before_out, 0);
    assert_eq!(rt.stats.commits, commits_before_out);
    assert!(rt.live_only_events() - live_before_out >= 20);
    let out_w_live = rt
        .presented("outline-inspector")
        .expect("outline-inspector")
        .0[2];
    assert!((out_w_live - (out_w_before + 60.0)).abs() <= 2.0);

    rt.pointer_up(ox - 60.0, oy);
    rt.step();
    assert!((rt.main_win().outline_inspector_width - (init_outline + 60.0)).abs() <= 1.0);
    audit_runtime(&rt).assert_clean("after-outline-live-drag");

    // 3. Strict live_only correctness check produces zero stale-view warnings.
    rt.check_live_only(true);
    let (sx2, sy2) = rt.find("sidebar-resize-handle").unwrap();
    rt.pointer_move(sx2, sy2);
    rt.pointer_down(sx2, sy2);
    rt.frame(0.30);
    rt.pointer_move(sx2 - 12.0, sy2);
    rt.step();
    rt.pointer_up(sx2 - 12.0, sy2);
    rt.step();
    assert!(rt.live_only_warnings().is_empty());
}

#[test]
fn settled_workbench_has_zero_idle_redraw_spin() {
    let md = "# Idle Stability\n\nBody with $E = mc^2$ and **bold**.\n";
    let mut rt = open_live_runtime(md, (1280.0, 800.0));
    settle_math_and_layout(&mut rt);
    rt.settle_frames(4);

    let commits_at_rest = rt.stats.commits;
    let rebuilds_at_rest = rt.stats.rebuilds;
    let mut any_animating = false;
    for _ in 0..30 {
        any_animating |= rt.frame(FRAME_DT);
    }

    assert_eq!(rt.stats.commits, commits_at_rest);
    assert_eq!(rt.stats.rebuilds, rebuilds_at_rest);
    assert!(!any_animating);
    assert!(!rt.state.app.islands.math.poll());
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
        let sheet =
            DocumentStyleSheet::resolve(if i % 2 == 0 { dark } else { light }, &typo, &custom);
        acc += sheet.h1.font.line_px() + sheet.paragraph.margin_bottom;
    }
    assert!(acc > 0.0);
    assert!(t0.elapsed().as_secs_f64() < 0.25);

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
    assert!(keys.len() >= 100);
    assert!(t1.elapsed().as_secs_f64() < 0.75);

    let t2 = Instant::now();
    let raster = rasterize_math_direct(
        "\\sum_{i=1}^n i^2 = \\frac{n(n+1)(2n+1)}{6}",
        true,
        18.0,
        [235, 238, 245, 255],
        1.0,
    )
    .expect("direct RaTeX rasterization");
    assert!(raster.width > 20.0 && raster.height > 10.0);
    assert!(t2.elapsed().as_secs_f64() < 2.0);

    let store = MathStore::new();
    let sample_keys: Vec<_> = keys.into_iter().take(4).collect();
    store.prefetch_batch(sample_keys.clone(), MathPriority::Warmup);
    wait_until(5, 10, "MathStore warmup", || store.is_settled());
    for key in &sample_keys {
        assert!(matches!(
            store.lookup(key),
            pica_workbench::render_queue::Slot::Ready(_)
        ));
    }
    assert!(store.is_settled());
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
    let mut rt = open_live_runtime(md, (1440.0, 900.0));
    settle_math_and_layout(&mut rt);

    assert!(rt.has_key_prefix("rich-obj-edit-math-"));
    assert!(rt.has_key_prefix("rich-obj-copy-math-"));
    assert!(rt.has_key_prefix("rich-obj-export-math-"));
    assert!(rt.has_key_prefix("rich-obj-export-mermaid-"));
    assert!(rt.has_key_prefix("rich-obj-export-code-"));
    audit_runtime(&rt).assert_clean("rune-native-features-default");

    assert!(rt.find(crate::perf_monitor::PERF_HUD_KEY).is_none());
    rt.with_tx(|s, tx| {
        crate::workbench_host::dispatch_command_effect(
            s,
            MAIN_WINDOW_KEY,
            crate::commands::CommandEffect::TogglePerfMonitor,
            tx,
        );
    });
    assert!(rt.find(crate::perf_monitor::PERF_HUD_KEY).is_some());
    audit_runtime(&rt).assert_clean("rune-native-features-perf-hud");

    rt.with_tx(|s, tx| {
        crate::workbench_host::dispatch_command_effect(
            s,
            MAIN_WINDOW_KEY,
            crate::commands::CommandEffect::TogglePerfMonitor,
            tx,
        );
    });
    assert!(rt.find(crate::perf_monitor::PERF_HUD_KEY).is_none());

    rt.settle_frames(2);
    assert!(rune::memo::region_warnings().is_empty());
}

#[test]
fn issue_497_virtual_height_table_tight_overscan_and_anchor_tab_restore() {
    let long_a = build_large_40k_markdown();
    let short_b = "# Second Tab\n\nShort reference note.\n";
    let (temp, state, ids) = TestWorkbench::new()
        .with_files(&[("long_a.md", &long_a), ("short_b.md", short_b)])
        .open_markdown("long_a.md")
        .open_markdown("short_b.md")
        .live()
        .into_state_and_ids();
    let [id_a, id_b] = ids[..] else {
        unreachable!()
    };
    let slot = state.windows[MAIN_WINDOW_KEY].sub.dock.active_pane;
    let mut rt = TestRuntime::boot_app(Some(temp), state, (1280.0, 820.0), true, true);

    rt.with_tx(|s, tx| {
        crate::workbench_host::activate_pane_tab(
            s,
            MAIN_WINDOW_KEY,
            slot,
            &crate::dock::PaneTab::Document(id_a),
            tx,
        );
    });
    rt.settle_frames(5);

    let mounted_blocks = rt.keys_with_prefix("block-").len();
    assert!(mounted_blocks > 0 && mounted_blocks <= 45);
    let measured_initial = rt
        .main_win()
        .virtual_height_table
        .borrow()
        .measured_count(id_a);
    assert!(measured_initial >= mounted_blocks.min(8));
    assert!(rt.live_only_warnings().is_empty());

    rt.scroll_wheel("document-scroll", 14, -300.0);
    rt.settle_frames(24);
    let scroll_before_switch = rt.main_win().editor_scroll_y.get();
    assert!(scroll_before_switch > 400.0);

    rt.with_tx(|s, tx| {
        crate::workbench_host::activate_pane_tab(
            s,
            MAIN_WINDOW_KEY,
            slot,
            &crate::dock::PaneTab::Document(id_b),
            tx,
        );
    });
    rt.settle_frames(5);
    let saved_anchor = rt
        .main_win()
        .sub
        .saved_doc_scroll_anchors
        .get(&(slot, id_a))
        .cloned()
        .expect("SavedDocScroll captured");
    assert!(saved_anchor.virtual_anchor.is_some());
    assert!(rt.main_win().editor_scroll_y.get() < 5.0);

    rt.with_tx(|s, tx| {
        crate::workbench_host::activate_pane_tab(
            s,
            MAIN_WINDOW_KEY,
            slot,
            &crate::dock::PaneTab::Document(id_a),
            tx,
        );
    });
    rt.settle_frames(7);
    let scroll_after_return = rt.main_win().editor_scroll_y.get();
    assert!((scroll_after_return - scroll_before_switch).abs() < 40.0);
    assert_eq!(rt.paint_keep_mismatches(), 0);
    assert!(rt.live_only_warnings().is_empty());
}
