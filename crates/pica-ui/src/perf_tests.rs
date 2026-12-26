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

#[test]
fn issue_599_coalesced_ipc_queue_batches_concurrent_agent_mutations() {
    use std::sync::mpsc;

    let n = 8usize;
    let mut wb = crate::test_support::TestWorkbench::new().enable_all_plugins();
    for i in 0..n {
        wb = wb.with_file(
            &format!("batch_{i}.md"),
            format!("# Coalesce {i}\n\nSeed line {i}.\n"),
        );
    }
    let mut rt = wb
        .open_markdown("batch_0.md")
        .live()
        .boot_strict((1000.0, 700.0), true);
    let queue = crate::ipc_mcp_host::CoalescedIpcQueue::default();
    let ws = rt.state.workspace.root().to_path_buf();

    // Read each file's current revision, then enqueue all 8 concurrent mutating IPC
    // commands into one burst.
    let mut revs = Vec::with_capacity(n);
    rt.update(|s, _| {
        for i in 0..n {
            let res = s
                .workspace
                .mcp_mut()
                .execute_command(
                    "claude-code",
                    "doc_read",
                    serde_json::json!({ "path": format!("batch_{i}.md") }),
                    None,
                )
                .expect("doc_read");
            revs.push(res["revision"].as_u64().expect("rev"));
        }
    });

    let mut receivers = Vec::with_capacity(n);
    for (i, rev) in revs.into_iter().enumerate() {
        let (tx, rx) = mpsc::sync_channel(1);
        queue.enqueue_for_test(crate::ipc_mcp_host::PendingMutatingCmd {
            workspace: Some(ws.clone()),
            command: "doc_edit_section".to_owned(),
            args: serde_json::json!({
                "path": format!("batch_{i}.md"),
                "expected_revision": rev,
                "section_slug": format!("coalesce-{i}"),
                "mode": "append",
                "markdown": format!("\nLine {i}."),
            }),
            client: Some("claude-code".to_owned()),
            mode: Some("inline-review".to_owned()),
            reply_tx: tx,
        });
        receivers.push(rx);
    }

    let before = crate::perf_monitor::whitebox::snapshot();
    rt.update(|s, tx| {
        let mutated = queue.drain_on_ui_thread(s, tx);
        assert!(mutated, "batch with mutating commands must commit UI frame");
    });
    let _ = rt.frame(FRAME_DT);

    for rx in receivers {
        let resp = rx.recv().expect("per-caller response");
        assert!(
            matches!(resp, pica_ipc::Response::CommandResult { .. }),
            "unexpected IPC response: {resp:?}"
        );
    }

    let delta = crate::perf_monitor::whitebox::snapshot().since(before);
    assert_eq!(
        delta.ipc_coalesced_batches, 1,
        "8 concurrent mutating IPC commands must drain in 1 coalesced batch"
    );
    assert_eq!(
        delta.ipc_frame_commits, 1,
        "8 concurrent mutating IPC commands must trigger exactly 1 Rune frame commit"
    );
    assert_eq!(delta.snapshot_cache_clears, 0);
}

#[test]
fn issue_599_agent_burst_40k_doc_passes_t1_t4_and_whitebox_budgets() {
    use crate::layout_audit::audit_transition_frames;
    use crate::perf_monitor::whitebox;
    use crate::test_support::AgentBurstHarness;

    // Build a 40k-word document with headings, math, code, tables, and Mermaid diagrams.
    let mut md = build_large_40k_markdown();
    md.push_str(
        "\n## 附录：Mermaid 与块级公式\n\n\
         $$\\int_0^\\infty e^{-x^2}\\,dx = \\frac{\\sqrt{\\pi}}{2}$$\n\n\
         ```mermaid\nflowchart LR\n  A[Agent] --> B[Pica]\n```\n\n",
    );

    let mut harness = AgentBurstHarness::open("stress_40k.md", &md, (1280.0, 820.0));
    settle_math_and_layout(&mut harness.rt);
    let doc_id = harness.doc_id;
    assert!(
        harness.rt.find("document-virtual-blocks").is_some(),
        "40k fixture must engage virtualized document path"
    );

    let wb_start = whitebox::snapshot();
    let mut frame_times_ms: Vec<f64> = Vec::with_capacity(64);
    let mut total_agent_batches = 0u64;

    // Execute 54 mixed Agent edits (exceeding old 32-step LINEAGE_DEPTH cliff):
    // - top insertions shifting every subsequent block index
    // - partial overlaps and multi-edit rewrites
    // - inline & display math diffs, code diffs, pure deletions
    // - desktop `pica_batch` multi-op calls
    // Actively interleave pointer_move & wheel to inject real `CommitWhy::INPUT`!
    for step in 0..54usize {
        if step % 3 == 0 {
            harness.jiggle_pointer();
        }
        if step % 9 == 4 {
            harness.wheel_step(-180.0);
        }

        let text_now = harness.rt.doc_text(doc_id);
        let t0 = Instant::now();
        if step == 10 || step == 35 {
            // Exercise desktop `pica_batch` with two read/write operations in one round-trip.
            let rev = harness.read_revision("claude-code");
            let anchor = text_now.find("补充段落（第 1 节）").unwrap_or(0);
            let batch_res = harness
                .run_cli(
                    "pica_batch",
                    serde_json::json!({
                        "operations": [
                            { "command": "doc_outline", "args": { "path": "stress_40k.md" } },
                            {
                                "command": "doc_apply_edits",
                                "args": {
                                    "path": "stress_40k.md",
                                    "expected_revision": rev,
                                    "edits": [{
                                        "range": { "start": anchor, "end": anchor },
                                        "replacement": format!("【Batch-{step}】"),
                                    }],
                                }
                            }
                        ]
                    }),
                    "claude-code",
                    Some("inline-review"),
                )
                .expect("desktop pica_batch");
            assert_eq!(batch_res["all_succeeded"], true);
            total_agent_batches += 1;
        } else if step % 6 == 0 {
            // Top structural block insertion (forces block_index shift across >200 blocks!).
            let pos = text_now.find("\n\n").map_or(0, |i| i + 2);
            let ins = format!(
                "Agent 插入段落 #{step}：验证公式 $a_{{{step}}}^2 + b_{{{step}}}^2 = c^2$ 无重影。\n\n"
            );
            let _ = harness.apply_edit("claude-code", "inline-review", pos..pos, &ins);
            total_agent_batches += 1;
        } else if step % 6 == 3 {
            // Pure deletion edit.
            if let Some(pos) = text_now.find("无重影。") {
                let _ =
                    harness.apply_edit("codex", "inline-review", pos..(pos + "无重影。".len()), "");
                total_agent_batches += 1;
            }
        } else {
            // Overlapping / partial-overlap replacement near top visible viewport.
            let target = "第 1 节讨论";
            if let Some(pos) = text_now.find(target) {
                let end = (pos + target.len() + 18).min(text_now.len());
                let mut safe_end = end;
                while safe_end < text_now.len() && !text_now.is_char_boundary(safe_end) {
                    safe_end += 1;
                }
                let rep = format!("{target} [rev-{step} $\\alpha_{{{step}}}$] ");
                let _ = harness.apply_edit("claude-code", "inline-review", pos..safe_end, &rep);
                total_agent_batches += 1;
            }
        }

        let _ = harness.rt.frame(FRAME_DT);
        frame_times_ms.push(t0.elapsed().as_secs_f64() * 1000.0);

        // Audit transient frames immediately after representative burst steps (no settle!).
        if matches!(step, 0 | 6 | 18 | 36 | 53) {
            audit_transition_frames(
                &mut harness.rt,
                doc_id,
                4,
                false,
                &format!("agent-burst-step-{step}"),
            )
            .assert_clean(&format!("agent-burst-t1-t4-step-{step}"));
        }
    }

    let wb_burst = whitebox::snapshot().since(wb_start);
    assert_eq!(
        wb_burst.sync_math_rasterizes, 0,
        "Diff/review rendering must NEVER synchronously rasterize RaTeX on the UI thread (#599 L3)"
    );
    assert_eq!(
        wb_burst.snapshot_cache_clears, 0,
        "Agent edits must NEVER call snapshot_cache.clear() (#599 L2)"
    );
    assert!(
        wb_burst.diagnostics_runs <= total_agent_batches,
        "diagnostics must run at most once per coalesced batch: runs={} > batches={}",
        wb_burst.diagnostics_runs,
        total_agent_batches
    );
    assert!(
        harness.rt.stats.layout_nodes < 2500,
        "virtualized layout_nodes must stay bounded during 54-step Agent burst: {}",
        harness.rt.stats.layout_nodes
    );

    // Pure scroll + pointer hover frames with pending review hunks must execute
    // ZERO visual diff recomputations and ZERO full syntax reparses (#599 L3).
    let _ = harness.rt.frame(FRAME_DT);
    let wb_scroll_start = whitebox::snapshot();
    for _ in 0..6 {
        harness.jiggle_pointer();
        harness.wheel_step(-120.0);
    }
    let wb_scroll = whitebox::snapshot().since(wb_scroll_start);
    assert_eq!(
        wb_scroll.sync_math_rasterizes, 0,
        "scroll/hover frames must not synchronously rasterize math"
    );
    assert_eq!(
        wb_scroll.visual_diff_computes, 0,
        "scroll/hover frames must hit VisualBlockDiffPlan cache (0 recomputes), got {}",
        wb_scroll.visual_diff_computes
    );
    assert_eq!(
        wb_scroll.full_syntax_parses, 0,
        "scroll/hover frames must not re-parse visual diff syntax trees, got {}",
        wb_scroll.full_syntax_parses
    );

    // Clicking Keep All must clear all agent_decorations & hunks on FRAME 1 (T3, zero 5s ghost).
    assert!(
        harness.rt.has_key("agent-inline-keep-all"),
        "unified review bar must expose Keep All button"
    );
    harness.rt.click("agent-inline-keep-all");
    audit_transition_frames(&mut harness.rt, doc_id, 18, true, "after-keep-all")
        .assert_clean("agent-burst-after-keep-all");

    // Stage one more inline edit, then perform an external disk reload (`replace_from_disk`)
    // and assert frame-1 zero zombie review bar and zero lingering decorations (T3 / G6).
    let _ = harness.apply_edit("claude-code", "inline-review", 0..0, "<!-- agent -->\n");
    let _ = harness.rt.frame(FRAME_DT);
    assert!(harness.rt.state.app.inline_review.total_count() > 0);
    harness.reload_from_disk("# Reloaded From Disk\n\nClean canonical body.\n");
    audit_transition_frames(&mut harness.rt, doc_id, 10, true, "after-disk-reload")
        .assert_clean("agent-burst-after-disk-reload");
    assert_eq!(harness.rt.state.app.inline_review.total_count(), 0);
    assert!(!harness.rt.has_key("agent-inline-review-bar"));

    assert_eq!(harness.rt.paint_keep_mismatches(), 0);
    assert!(harness.rt.live_only_warnings().is_empty());

    // Sanity check P95 frame time stays well bounded (debug-mode generous ceiling,
    // while white-box counters enforce deterministic zero-regression work budgets).
    frame_times_ms.sort_by(f64::total_cmp);
    let p95_idx = ((frame_times_ms.len() as f64) * 0.95) as usize;
    let p95 = frame_times_ms[p95_idx.min(frame_times_ms.len() - 1)];
    assert!(
        p95 < 500.0,
        "debug P95 agent-burst frame time unexpectedly stalled: {p95:.1}ms"
    );
}

#[test]
fn bytes_may_contain_media_ignores_plain_bangs_callouts_and_code() {
    use crate::rich_islands::media::bytes_may_contain_media;

    for clean in [
        "Hello!",
        "a != b && !flag",
        "println!(\"hi\");",
        "> [!NOTE]\n> body text",
        "plain paragraph with no media",
    ] {
        assert!(
            !bytes_may_contain_media(clean.as_bytes()),
            "unexpected media match for {clean:?}"
        );
    }
    for media in [
        "![](a.png)",
        "![alt text][ref]",
        "prefix <img src=\"a.png\"> suffix",
        "<VIDEO src=\"v.mp4\"></VIDEO>",
        "<audio src=\"a.mp3\"></audio>",
    ] {
        assert!(
            bytes_may_contain_media(media.as_bytes()),
            "expected media match for {media:?}"
        );
    }
}

#[test]
fn effective_custom_syntax_bundle_cache_hit_reuses_compiled_rules() {
    let global = pica_markdown::CustomSyntaxRuleSet::default();
    let ws = pica_markdown::CustomSyntaxRuleSet::default();
    let a = crate::custom_syntax::effective_custom_syntax_bundle(&global, &ws);
    let b = crate::custom_syntax::effective_custom_syntax_bundle(&global, &ws);
    assert!(std::rc::Rc::ptr_eq(&a.compiled, &b.compiled));
    assert_eq!(a.signature, b.signature);
}

#[test]
fn large_cjk_doc_atomic_guard_and_slash_menu_handle_multibyte_boundaries() {
    let prefix =
        "这是一段包含多字节中文字符的段落，用于验证边界窗口切片不会 panic。\n\n".repeat(120);
    let md = format!("{prefix}$$\nx^2 + y^2 = z^2\n$$\n\n尾部中文正文。\n");
    let mut rt = open_live_runtime(&md, (1280.0, 820.0));
    let id = rt.active_doc();
    rt.focus_editor();
    let after_math = md.find("尾部中文正文。").unwrap();
    rt.select_range(after_math..after_math);
    rt.press_key(Key::Backspace);
    rt.settle_frames(2);
    // Also exercise slash menu line-start lookup at EOF after CJK text.
    let end = rt.doc_text(id).len();
    rt.select_range(end..end);
    rt.press_key(Key::Text("/".to_owned()));
    rt.settle_frames(2);
    assert!(rt.doc_text(id).ends_with('/'));
}
