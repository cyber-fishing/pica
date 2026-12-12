//! Thin benchmark drivers used exclusively by `benches/layout_and_render.rs`.
//!
//! Kept `#[doc(hidden)]` so Criterion benchmarks can measure the real layout
//! engine, RaTeX direct rasterizer, and headless Rune `Runtime` pipeline without
//! widening the public API of `pica-ui`.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use pica_buffer::Rope;
use pica_editor::ProjectionPolicy;
use pica_markdown::SyntaxTree;
use pica_settings::{
    BlockStyleOverride, InlineStyleOverride, SyntaxStylesSettings, TypographySettings,
};
use rune::{Env, Key, KeyEvent, Mods, Runtime};
use serde::Serialize;

use crate::layout_engine::DocumentStyleSheet;
use crate::rich_islands::math::{extract_math_keys_with_sheet, rasterize_math_direct};
use crate::state::{MAIN_WINDOW_KEY, WindowHost, WorkbenchRead, WorkbenchState};
use crate::theme::WorkbenchTheme;

/// Rich multi-construct Markdown document (frontmatter, headings with inline math,
/// bold/code/links, 2D table with math, callout, blockquote, fenced code, display math).
pub const RICH_BENCH_MD: &str = "\
---
title: Benchmark Document
draft: false
---

# 矩阵分解与谱定理 $\\lambda_i \\ge 0$

本段包含 **醒目粗体**、*斜体*、`inline_code()`、~~删除线~~、[参考链接](https://example.com) 以及行内公式 $E = mc^2$ 和 $\\sum_{i=1}^n x_i^2$。

## 2. 表格内的公式与粗体 $\\det(A - \\lambda I) = 0$

| 算法名称 | 复杂度表达式 | 备注说明 |
| :--- | :---: | ---: |
| **快速傅里叶变换** | $O(n \\log n)$ | 频域卷积 |
| 奇异值分解 `SVD` | $A = U \\Sigma V^T$ | 低秩逼近 |
| 高斯积分 | $\\int_{-\\infty}^{\\infty} e^{-x^2}\\,dx = \\sqrt{\\pi}$ | 正态归一化 |

> [!NOTE]
> Callout 卡片内含 **粗体** 与公式 $\\nabla \\cdot \\mathbf{E} = \\rho / \\varepsilon_0$。

```rust
fn solve_block_metrics(base_size: f32, scale: f32) -> f32 {
    (base_size * scale).clamp(10.0, 56.0)
}
```

$$
\\mathcal{F}\\{f\\}(\\omega) = \\int_{-\\infty}^{\\infty} f(t)\\,e^{-i\\omega t}\\,dt
$$
";

/// Generates a ~40k-byte (~250+ top-level block) virtualized Markdown document.
#[must_use]
pub fn large_40k_markdown() -> String {
    let mut md = String::with_capacity(64 * 1024);
    md.push_str("# 大型 4 万字技术手册性能基准\n\n");
    for section in 0..55 {
        md.push_str(&format!(
            "## 第 {} 章 渲染管线与增量缓存 $\\tau_{{{}}} = \\frac{{1}}{{{}}}$\n\n",
            section + 1,
            section + 1,
            section + 2
        ));
        md.push_str(&format!(
            "第 {} 节讨论 **零重建拖动**、`El::virtual_rows` 虚拟滚动以及增量 CST 解析，含行内公式 $\\sum_{{k=1}}^{{{}}} k = \\frac{{{}(n+1)}}{{2}}$ 与中英文混排。\n\n",
            section + 1,
            section + 4,
            section + 1
        ));
        md.push_str(&format!(
            "补充段落（第 {} 节）：主线程避免阻塞 I/O 与全量重排，使用 `Live<f32>` 与 `memo` 跳过未变更块重建。\n\n",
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
            md.push_str("> 性能守恒定律：静止时零重绘，拖动时零 `view()` 重建。\n\n");
        }
    }
    md
}

/// Benchmarks `DocumentStyleSheet::resolve` in default or heavily customized mode.
#[must_use]
pub fn bench_resolve_stylesheet(dark: bool, custom: bool) -> f32 {
    let theme = WorkbenchTheme::new(dark);
    let typo = TypographySettings::default();
    let styles = if custom {
        SyntaxStylesSettings {
            strong: InlineStyleOverride {
                color: Some("#FF6B4A".to_owned()),
                background: Some("amber".to_owned()),
                font_scale: Some(1.15),
                ..InlineStyleOverride::default()
            },
            h1: BlockStyleOverride {
                background: Some("indigo".to_owned()),
                border_left: Some(4.0),
                font_scale: Some(1.9),
                ..BlockStyleOverride::default()
            },
            quote: BlockStyleOverride {
                background: Some("amber".to_owned()),
                border_left: Some(4.0),
                ..BlockStyleOverride::default()
            },
            ..SyntaxStylesSettings::default()
        }
    } else {
        SyntaxStylesSettings::default()
    };
    let sheet = DocumentStyleSheet::resolve(theme, &typo, &styles);
    sheet.h1.font.line_px()
        + sheet.paragraph.margin_bottom
        + sheet.quote.padding_x
        + sheet.table_body_font.line_px()
}

/// Benchmarks CST-driven math formula key extraction across an entire document.
#[must_use]
pub fn bench_extract_math_keys(rope: &Rope, tree: &SyntaxTree) -> usize {
    let theme = WorkbenchTheme::new(true);
    let sheet = DocumentStyleSheet::resolve(
        theme,
        &TypographySettings::default(),
        &SyntaxStylesSettings::default(),
    );
    extract_math_keys_with_sheet(
        rope,
        tree,
        0..tree.top_level_count(),
        theme,
        &sheet,
        1.0,
        512,
    )
    .len()
}

/// Benchmarks single-hop RaTeX direct `tiny-skia` rasterization.
#[must_use]
pub fn bench_rasterize_math_direct(latex: &str, display: bool) -> Option<(f32, f32)> {
    rasterize_math_direct(latex, display, 16.0, [235, 238, 245, 255], 1.0)
        .ok()
        .map(|r| (r.width, r.height))
}

/// Headless Rune workbench runtime fixture for Criterion frame benchmarks.
pub struct HeadlessWorkbenchBench {
    scratch_root: PathBuf,
    rt: Runtime<WorkbenchState>,
    scroll_pt: (f32, f32),
    sidebar_pt: (f32, f32),
    sidebar_dragging: bool,
    editor_focused: bool,
}

impl Drop for HeadlessWorkbenchBench {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.scratch_root);
    }
}

impl HeadlessWorkbenchBench {
    /// Opens an isolated scratch workspace containing `markdown` in Live WYSIWYG mode
    /// and settles initial layout and RaTeX math rasters.
    pub fn open(markdown: &str, size: (f32, f32)) -> Result<Self, String> {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let scratch_root =
            std::env::temp_dir().join(format!("pica-rune-bench-{}-{nonce}", std::process::id()));
        let ws = scratch_root.join("workspace");
        fs::create_dir_all(&ws).map_err(|e| format!("create bench dir: {e}"))?;
        fs::write(ws.join("bench.md"), markdown).map_err(|e| format!("write bench doc: {e}"))?;

        let mut state =
            WorkbenchState::open_for_tests(&ws).map_err(|e| format!("open workspace: {e}"))?;
        if let Some(w) = state.windows.get_mut(MAIN_WINDOW_KEY) {
            let all = pica_workbench::plugins::all_plugins_enabled();
            for plugin in pica_workbench::plugins::OFFICIAL_PLUGINS {
                w.settings_panel
                    .set_plugin_enabled(plugin.id, all.enabled(plugin.id));
            }
            let _ = w.settings_panel.save();
        }
        state
            .open_markdown("bench.md")
            .map_err(|e| format!("open bench.md: {e}"))?;
        let _ = state.route(MAIN_WINDOW_KEY, |w| {
            w.set_projection(ProjectionPolicy::LiveWysiwyg);
        });

        let mut rt = crate::window::app(state).headless_runtime(size, Env::new(true, 1.0));
        rt.check_live_only(false);
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);

        // Settle background math rasters so steady-state frame benchmarks measure
        // settled rendering rather than cold worker startup.
        let deadline = Instant::now() + Duration::from_secs(6);
        while Instant::now() < deadline {
            rt.frame(1.0 / 60.0);
            if rt.state.app.islands.math.poll() {
                rt.invalidate();
                continue;
            }
            if rt.state.app.islands.math.is_settled() {
                break;
            }
            std::thread::sleep(Duration::from_millis(8));
        }
        rt.settle_all();
        rt.frame(1.0 / 60.0);

        let scroll_pt = rt
            .find("document-scroll")
            .ok_or_else(|| "missing document-scroll".to_owned())?;
        let sidebar_pt = rt
            .find("sidebar-resize-handle")
            .ok_or_else(|| "missing sidebar-resize-handle".to_owned())?;

        Ok(Self {
            scratch_root,
            rt,
            scroll_pt,
            sidebar_pt,
            sidebar_dragging: false,
            editor_focused: false,
        })
    }

    /// Forces one full view rebuild + layout + paint pass and returns `layout_nodes`.
    pub fn render_invalidated_frame(&mut self) -> usize {
        self.rt.invalidate();
        self.rt.frame(1.0 / 60.0);
        self.rt.stats.layout_nodes
    }

    /// Drives one wheel scroll increment through `document-scroll` and returns `layout_nodes`.
    pub fn step_wheel_scroll(&mut self, dy: f32) -> usize {
        self.rt.wheel(self.scroll_pt.0, self.scroll_pt.1, dy);
        self.rt.frame(1.0 / 60.0);
        self.rt.stats.layout_nodes
    }

    /// Drives one `live_only` pointer move step on `sidebar-resize-handle` and returns `rebuilds`.
    pub fn step_live_sidebar_drag(&mut self, dx: f32) -> u64 {
        if !self.sidebar_dragging {
            self.rt.pointer_move(self.sidebar_pt.0, self.sidebar_pt.1);
            self.rt.pointer_down(self.sidebar_pt.0, self.sidebar_pt.1);
            self.rt.frame(1.0 / 60.0);
            self.sidebar_dragging = true;
        }
        self.rt
            .pointer_move(self.sidebar_pt.0 + dx, self.sidebar_pt.1);
        self.rt.frame(1.0 / 60.0);
        self.rt.stats.rebuilds
    }

    /// Drives one incremental typing or backspace edit frame and returns `stats.shaped`.
    pub fn step_incremental_edit(&mut self, insert: bool) -> u32 {
        if !self.editor_focused {
            if let Some(leaf_key) = self
                .rt
                .elements()
                .into_iter()
                .find(|e| {
                    !e.exiting
                        && e.key.as_deref().is_some_and(|k| k.starts_with("leaf-"))
                        && e.label.as_deref().is_some_and(|l| l.contains("Paragraph"))
                })
                .and_then(|e| e.key)
            {
                let _ = self.rt.try_click(&leaf_key);
                self.rt.frame(1.0 / 60.0);
                self.rt.frame(1.0 / 60.0);
            }
            self.editor_focused = true;
        }
        let key = if insert {
            Key::Text("a".to_owned())
        } else {
            Key::Backspace
        };
        self.rt.key(KeyEvent {
            key,
            mods: Mods::default(),
        });
        self.rt.frame(1.0 / 60.0);
        self.rt.stats.shaped
    }
}

/// Summary percentiles (in milliseconds) for a batch of frame latencies.
#[derive(Clone, Debug, Default, Serialize)]
pub struct LatencySummary {
    /// Number of samples recorded.
    pub samples: usize,
    /// Median latency (P50) in milliseconds.
    pub p50_ms: f64,
    /// 95th percentile latency (P95) in milliseconds.
    pub p95_ms: f64,
    /// Maximum observed latency in milliseconds.
    pub max_ms: f64,
    /// Arithmetic mean latency in milliseconds.
    pub mean_ms: f64,
}

impl LatencySummary {
    fn from_samples(mut samples_ms: Vec<f64>) -> Self {
        if samples_ms.is_empty() {
            return Self::default();
        }
        samples_ms.sort_by(f64::total_cmp);
        let n = samples_ms.len();
        let sum: f64 = samples_ms.iter().sum();
        let p50 = samples_ms[n / 2];
        let p95 = samples_ms[((n * 95).saturating_sub(1)) / 100];
        let max = samples_ms[n - 1];
        Self {
            samples: n,
            p50_ms: p50,
            p95_ms: p95,
            max_ms: max,
            mean_ms: sum / (n as f64),
        }
    }
}

/// Structured performance and memory report emitted by `perf_memory_bench`.
#[derive(Clone, Debug, Serialize)]
pub struct PerfBenchReport {
    /// Files opened in this scenario.
    pub files: Vec<String>,
    /// Primary document source length in UTF-8 bytes.
    pub source_bytes: usize,
    /// Primary document source length in Unicode scalar values.
    pub source_chars: usize,
    /// Primary document top-level CST block count.
    pub top_level_blocks: usize,
    /// Retained Green CST heap bytes for the primary document.
    pub green_cst_bytes: usize,
    /// Green CST bytes divided by source UTF-8 bytes.
    pub green_bytes_per_source_byte: f64,
    /// Green CST bytes divided by source Unicode scalar values.
    pub green_bytes_per_char: f64,
    /// Cold workbench startup through empty first frame (ms).
    pub cold_start_ms: f64,
    /// Document open + initial parse + first frame time (ms).
    pub open_and_first_frame_ms: f64,
    /// 100-character continuous typing frame latency stats.
    pub typing: LatencySummary,
    /// 100-character continuous backspace frame latency stats.
    pub backspace: LatencySummary,
    /// 60-step rapid wheel scroll frame latency stats.
    pub scroll: LatencySummary,
    /// Peak layout node count seen across open, typing, and scroll.
    pub max_layout_nodes: usize,
    /// Process RSS after empty window startup (bytes, if available on this OS).
    pub idle_rss_bytes: Option<u64>,
    /// Process RSS after opening and settling all files in the scenario (bytes).
    pub after_open_rss_bytes: Option<u64>,
    /// Peak process RSS observed after typing and scrolling (bytes).
    pub peak_rss_bytes: Option<u64>,
    /// Process RSS after closing all tabs and waiting `close_wait_secs` (bytes).
    pub after_close_rss_bytes: Option<u64>,
    /// RSS after Rune has retired outgoing views and released unused runtime caches.
    pub after_rest_rss_bytes: Option<u64>,
    /// Configured `RichIslandMemoryBudget` ceiling in bytes.
    pub island_budget_limit_bytes: usize,
    /// Active island cache bytes after open + scroll.
    pub island_budget_peak_bytes: usize,
    /// Active island cache bytes after closing all tabs.
    pub island_budget_after_close_bytes: usize,
}

fn current_rss_bytes() -> Option<u64> {
    procwatch::memory_usage().resident
}

/// Runs a full headless release benchmark against `workspace_dir` opening `files`,
/// exercising 100 typing frames, 100 backspace frames, 60 rapid wheel scrolls,
/// and closing all tabs with `close_wait_secs` idle wait.
pub fn run_workspace_perf_bench(
    workspace_dir: &Path,
    files: &[String],
    close_wait_secs: u64,
) -> Result<PerfBenchReport, String> {
    run_workspace_perf_cycles(workspace_dir, files, close_wait_secs, 1)?
        .pop()
        .ok_or_else(|| "missing benchmark cycle".to_owned())
}

/// Repeats the same workload in one process and window to expose retained state.
/// The initial cold-start time is shared by all samples.
pub fn run_workspace_perf_cycles(
    workspace_dir: &Path,
    files: &[String],
    close_wait_secs: u64,
    cycles: usize,
) -> Result<Vec<PerfBenchReport>, String> {
    if cycles == 0 {
        return Err("cycles must be positive".to_owned());
    }
    if files.is_empty() {
        return Err("at least one markdown file must be provided".to_owned());
    }

    let cold_t0 = Instant::now();
    let mut state = WorkbenchState::open_for_tests(workspace_dir)
        .map_err(|e| format!("open workspace: {e}"))?;
    if let Some(w) = state.windows.get_mut(MAIN_WINDOW_KEY) {
        let all = pica_workbench::plugins::all_plugins_enabled();
        for plugin in pica_workbench::plugins::OFFICIAL_PLUGINS {
            w.settings_panel
                .set_plugin_enabled(plugin.id, all.enabled(plugin.id));
        }
        let _ = w.settings_panel.save();
    }
    let mut rt = crate::window::app(state).headless_runtime((1440.0, 900.0), Env::new(true, 1.0));
    rt.check_live_only(false);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    let cold_start_ms = cold_t0.elapsed().as_secs_f64() * 1000.0;
    let mut reports = Vec::new();
    for _ in 0..cycles {
        reports.push(run_cycle(&mut rt, files, close_wait_secs, cold_start_ms)?);
    }
    Ok(reports)
}

fn run_cycle(
    rt: &mut Runtime<WorkbenchState>,
    files: &[String],
    close_wait_secs: u64,
    cold_start_ms: f64,
) -> Result<PerfBenchReport, String> {
    let idle_rss_bytes = current_rss_bytes();

    // Open all requested files (last file becomes active, or first if only one).
    let open_t0 = Instant::now();
    let mut opened_ids = Vec::with_capacity(files.len());
    for file in files {
        let id = rt
            .state
            .open_markdown(file)
            .map_err(|e| format!("open {file}: {e}"))?;
        opened_ids.push(id);
    }
    let _ = rt.state.route(MAIN_WINDOW_KEY, |w| {
        w.set_projection(ProjectionPolicy::LiveWysiwyg);
    });
    rt.invalidate();
    rt.frame(1.0 / 60.0);
    let open_and_first_frame_ms = open_t0.elapsed().as_secs_f64() * 1000.0;

    // Allow initial visible rich islands (math, mermaid, media) to settle briefly.
    let settle_deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < settle_deadline {
        let changed = rt.state.app.islands.poll(1.0);
        if changed {
            rt.invalidate();
            rt.frame(1.0 / 60.0);
        }
        if rt.state.app.islands.is_settled() {
            break;
        }
        std::thread::sleep(Duration::from_millis(8));
    }
    rt.frame(1.0 / 60.0);

    let after_open_rss_bytes = current_rss_bytes();
    let mut max_layout_nodes = rt.stats.layout_nodes;

    let active_id = WorkbenchRead::active_document(&rt.state)
        .ok_or_else(|| "no active document after open".to_owned())?;
    let (source_bytes, source_chars, top_level_blocks, green_cst_bytes) = {
        let doc = rt
            .state
            .workspace
            .document(active_id)
            .ok_or_else(|| "active document missing".to_owned())?;
        let text = doc.text();
        let source_bytes = text.len();
        let source_chars = text.to_string().chars().count();
        let top_level_blocks = doc.syntax().top_level_count();
        let green_cst_bytes = doc.syntax().green_memory_bytes();
        (
            source_bytes,
            source_chars,
            top_level_blocks,
            green_cst_bytes,
        )
    };

    // Focus the editor by clicking the first visible body leaf.
    if let Some(leaf_key) = rt
        .elements()
        .into_iter()
        .find(|e| !e.exiting && e.key.as_deref().is_some_and(|k| k.starts_with("leaf-")))
        .and_then(|e| e.key)
    {
        let _ = rt.try_click(&leaf_key);
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);
    }

    // Warm up one keystroke so revealed-source editing settles.
    rt.key(KeyEvent {
        key: Key::Text("X".to_owned()),
        mods: Mods::default(),
    });
    rt.frame(1.0 / 60.0);

    // Measure 100 continuous typing frames (ASCII + CJK mix).
    let chars = ["a", "b", "c", "1", "2", "测", "试", "性", "能", "!"];
    let mut typing_ms = Vec::with_capacity(100);
    for idx in 0..100 {
        let ch = chars[idx % chars.len()];
        let t0 = Instant::now();
        rt.key(KeyEvent {
            key: Key::Text(ch.to_owned()),
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        typing_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        max_layout_nodes = max_layout_nodes.max(rt.stats.layout_nodes);
    }

    // Measure 100 continuous backspace frames.
    let mut backspace_ms = Vec::with_capacity(100);
    for _ in 0..100 {
        let t0 = Instant::now();
        rt.key(KeyEvent {
            key: Key::Backspace,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        backspace_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        max_layout_nodes = max_layout_nodes.max(rt.stats.layout_nodes);
    }

    // Measure 60 rapid wheel scroll frames.
    let scroll_pt = rt.find("document-scroll").unwrap_or((720.0, 450.0));
    let mut scroll_ms = Vec::with_capacity(60);
    for _ in 0..60 {
        let t0 = Instant::now();
        rt.wheel(scroll_pt.0, scroll_pt.1, -320.0);
        rt.frame(1.0 / 60.0);
        scroll_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        max_layout_nodes = max_layout_nodes.max(rt.stats.layout_nodes);
    }

    // Poll once after scroll so media/mermaid/math budget reflects settled usage.
    let _ = rt.state.app.islands.poll(1.0);
    let island_budget_limit_bytes = rt.state.app.islands.budget.limit_bytes();
    let island_budget_peak_bytes = rt.state.app.islands.budget.total_bytes();
    let peak_rss_bytes = current_rss_bytes()
        .into_iter()
        .chain(after_open_rss_bytes)
        .max();

    // Close every open document cleanly and release idle island caches.
    for id in opened_ids {
        let path = rt
            .state
            .workspace
            .document_path(id)
            .map(|p| p.as_str().to_owned());
        let _ = rt.state.route(MAIN_WINDOW_KEY, |w| {
            w.force_close(id);
        });
        if let Some(path) = path {
            rt.state.app.islands.remove_document(&path);
        }
    }
    rt.state.app.islands.release_idle_caches();
    rt.invalidate();
    rt.frame(1.0 / 60.0);
    if close_wait_secs > 0 {
        std::thread::sleep(Duration::from_secs(close_wait_secs));
    }
    let after_close_rss_bytes = current_rss_bytes();
    let island_budget_after_close_bytes = rt.state.app.islands.budget.total_bytes();
    // Sleeping alone doesn't advance a headless runtime's animations or invoke rest.
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    rt.rest();
    let after_rest_rss_bytes = current_rss_bytes();

    Ok(PerfBenchReport {
        files: files.to_vec(),
        source_bytes,
        source_chars,
        top_level_blocks,
        green_cst_bytes,
        green_bytes_per_source_byte: if source_bytes > 0 {
            green_cst_bytes as f64 / source_bytes as f64
        } else {
            0.0
        },
        green_bytes_per_char: if source_chars > 0 {
            green_cst_bytes as f64 / source_chars as f64
        } else {
            0.0
        },
        cold_start_ms,
        open_and_first_frame_ms,
        typing: LatencySummary::from_samples(typing_ms),
        backspace: LatencySummary::from_samples(backspace_ms),
        scroll: LatencySummary::from_samples(scroll_ms),
        max_layout_nodes,
        idle_rss_bytes,
        after_open_rss_bytes,
        peak_rss_bytes,
        after_close_rss_bytes,
        after_rest_rss_bytes,
        island_budget_limit_bytes,
        island_budget_peak_bytes,
        island_budget_after_close_bytes,
    })
}
