# 全链路内存基线与性能优化记录

> 基线更新：2026-12-11（`main` 的 `a2e5b4e`）。后续与 `quiet-md` 的对照基准测试与降内存专项由 [#419](https://github.com/cyber-fishing/pica/issues/419) 跟踪。

2026-12-13 的[工作台内存与交互回归](desktop-regression.zh-CN.md)另列 Linux 实际窗口的开库、编辑、图片预览与批量替换数据。本文保留下方无头基线，跨平台对比时请区分 `Pss_Anon`、RSS 和 macOS 的物理占用。

---

## 1. 无头核心（`pica-buffer` + `pica-markdown` + `pica-editor`）当前实测

测量命令（独立 release 进程，Linux x86_64）：
```bash
cargo run --release --locked -p pica-editor --example memory_baseline -- one rich_10_mib
cargo bench -p pica-markdown --bench markdown --locked -- --measurement-time 1 --warm-up-time 0.2 --sample-size 10
```

### 1.1 Green CST 内存密度（目标 ≤ 4.0 B/char，当前未达标）
经过紧凑块存储优化（`b28065d` / `1f33298`）后，10 MiB 富 Markdown 语料的 Green CST 内存从早期 22.22 B/source-byte 降至 **7.718 B/source-byte**（80,925,154 字节）：

| 构成 | 字节数 | B/source-byte | 占比 |
| --- | ---: | ---: | ---: |
| 根块索引 `SumTree<BlockMeta>`（373,011 顶层块） | 24,144,256 | 2.303 | 29.8% |
| 节点头（455,907 × 48 B：`Arc` 16 + `GreenNode` 32） | 21,883,536 | 2.087 | 27.0% |
| 子存储（packed block words / `Many` 数组） | 34,897,362 | 3.328 | 43.1% |
| **合计** | **80,925,154** | **7.718** | **100%** |

关键结论：
- 开销主要集中在**每个顶层块的固定成本**，其中单纯的换行空行块（`BlankLines`，165,782 个）占顶层块数量的 **44.4%**、总 CST 内存的 **23.1%（约 18.7 MB）**，却只占原文文本的 1.58%。
- 多表格语料（`500_tables`）为 **22.78 B/source-byte**，深层嵌套容器（`50_nested_containers`）为 **69.8–72.5 B/source-byte**。

### 1.2 无头核心关闭文档后的内存归还
- 10 MiB 文档在无头核心中打开并投影后关闭释放（`Drop` + `malloc_trim(0)`）：进程 `RssAnon` 从 `155.8 MiB` 回落至 **`2.8 MiB`**，连续开关 4 轮无累积泄漏。
- 派生缓存均有字节上限（行内解析 LRU 32 MiB、块级诊断 LRU 64 MiB、全文诊断 16 MiB，`ViewportProjection` 128 块 / 2 MiB），随 `DocumentSession` 析构立即释放。

### 1.3 超大单块编辑
- 已修复 `process_emphasis` 二次遍历问题：2.4 MB 单个超大段落 32 次编辑耗时从 58.2 s 降至 8.22 s（单次编辑从 1,791 ms 降至 ~228 ms + 33 ms reparse）。
- 桌面层已在 `pica-ui` 增加 **64 KiB 超长单块快速源码安全阀**（渲染 8 KiB 有界视窗且完整保留无损 `Rope`），防止极端单块拖垮 UI 帧率。

---

## 2. Rune 桌面端现状与已知内存热点

### 2.1 当前实测观察
- **渲染与虚拟化（已验证良好）**：`scripts/pica-visual-check.py` 8 场景实测中，4 万字长文档启用 `El::virtual_rows` 后仅需 **~962 布局节点**、静止帧重绘 **0 帧**，增量打字 `< 4 ms`（`layout_and_render` / `perf_tests`）。
- **真机物理内存偏高（待治理）**：在 MacBook M5（macOS）含媒体会话的 `debug.txt` 报告中，进程物理内存达到 **478.77 MB**。

### 2.2 已定位的 4 项桌面端内存与主线程浪费（归入 [#419](https://github.com/cyber-fishing/pica/issues/419)）
1. **无用的 `HeightSumTree`**：`pica-editor` 仍为每个 `PaneState` 构建维护 `HeightSumTree`，但 Rune 宿主（`pica-ui`）已全面改用 `El::virtual_rows` + 高度估算，从未读取它。
2. **数学公式系统字体按工作线程重复加载**：`crates/pica-ui/src/rich_islands/math.rs` 用 `thread_local!` 持有 `SystemFontResolver`，大字体（如 23 MB 的 `Arial Unicode.ttf`）会在多个后台线程重复驻留。
3. **缺少全进程统一缓存总上限**：图片解码（128 MiB）、公式缓存（48 MiB）、PDF 光栅（64 MiB）、音频缓存（64 MiB）各自独立计费，叠加后缺乏跨模块 LRU 淘汰总红线。
4. **Mermaid 仍在主线程同步绘制**：`crates/pica-ui/src/rich_islands/mermaid.rs` 在 `view()` 中同步执行图表绘制，尚未移至后台线程。

> **历史数据说明**：2026-11 记录的旧 GPUI 桌面端 RSS（~575–604 MiB）与 `m4_performance` 固定宽度 shaper 数据均来自已归档的 GPUI 版本（`archive/main-gpui`），不再代表当前 Rune 桌面宿主。建立 Rune 桌面端真机基线及与 `quiet-md` 的 10 万 / 100 万字同口径对比测试已排入 [#419](https://github.com/cyber-fishing/pica/issues/419)。

---

## 3. #592 排查更新：macOS 1.5 GiB 常驻内存根因与治理（2026-12-24）

### 3.1 现场取证与根因定位
对运行中的 macOS `pica-desktop`（v1.0.10，单标签打开）采样显示：`RSS = 186 MiB`，但 `physical_footprint = 1,508 MiB`（`1,581,288,136 B`，峰值 `1.61 GiB`），堆碎片率 `0%`，C 分配器泄漏仅 `128 B`。

- **1,466 MiB（约 95%）来自 `pica-sync` 快照全量常驻**：`WindowSubsystems.sync_panel.snapshots: Vec<SnapshotManifest>` 在首帧即被 `tick_auto_backup` 触发全量加载——即便备份设置面板处于关闭状态且 `auto_backup_on_save == false`。该仓库含 14 个快照、每个约 33 万条记录（`SnapshotEntry` 72 B × `Vec` 容量 `524,288` ≈ 36 MiB/快照，外加每条记录的 `sha256` 与 `path` `String`）。
- **为何 Linux 回归和旧无头基准未捕获**：Linux 回归工作区无大规模备份快照历史，且旧无头基准仅覆盖编辑器语料、未挂载 `sync_panel` 备份仓库；此外 macOS `physical_footprint` 计入已换出/压缩匿名页，仅看 `RSS`（186 MiB）也会严重低估真实占用。

### 3.2 已落地的修复与护栏
1. **流式零 `Vec<SnapshotEntry>` 快照解析**（`crates/pica-sync/src/snapshot_io.rs`、`engine.rs`）：新增 `SnapshotSummary` 与流式 `parse_snapshot_summary` / `collect_snapshot_sha256s`（不构造 `Vec<SnapshotEntry>`、不分配 `path` 字符串、重复哈希不分配 `String`）；提供 `count_snapshots`、`list_snapshot_summaries`、`latest_snapshot`，并改造 `plan_backup` / `backup` / `plan_sync` / `garbage_collect` / `plan_garbage_collect` 不再调用 `list_snapshots()`。
2. **备份面板惰性加载与关闭 Trim**（`crates/pica-ui/src/sync_panel/`）：拆分为 `config_loaded` / `snapshots_loaded` 两阶段，`tick_auto_backup` 仅加载配置；打开备份设置时才拉取 `SnapshotSummary`；关闭且空闲时 `trim_idle_capacity()` 清空并收缩 `snapshots`。实测 10,000 文件 × 15 快照场景下：启动关闭时为 `0` 个 / `0.0 KiB`，打开后为 `15` 个 / `3.3 KiB`（对比 `list_snapshots` 的 `29.6 MiB`），关闭后回落 `0.0 KiB`。
3. **Rune GPU 预算、代码高亮记账与生命周期回收**：
   - 在 `prepare_desktop_startup()`（`crates/pica-ui/src/lib.rs`）中仅当 `!rune::is_headless()` 时调用 `ImageCache::set_gpu_budget(Some(rune::GpuBudget { resident: 96 MiB, volatile: 32 MiB }))`，避免无头测试 / pre-device 阶段将图像提交推迟到 `DeferredTail::PreDevice`。
   - 将 `HighlightStore` 纳入 `RichIslandMemoryBudget`（`CacheKind::Highlight`）。
   - 在 `crates/pica-ui/src/window/lifecycle.rs` 接入 `.on_active_trim(...)`、`.release_gpu_when_closed()` 以及关闭隐藏窗口时的空闲缓存 Trim。
   - `[profile.release]` 启用 `lto = "thin"` 与 `strip = "symbols"`（`Cargo.toml`）。
4. **桌面内存归因遥测扩展**（`crates/pica-ui/src/workbench_host/ipc_save/cli_router.rs`）：`pica status --json` 的 `memory` 字段新增 `rich_island_limit_bytes`、`rich_island_breakdown`、`sync_panel_snapshots_count`、`sync_panel_snapshots_bytes`、`open_documents_bytes`、`rune_image_gpu` 与 `procwatch_gauges`（注：`procwatch::gauges()` 在默认 release 构建下返回空集合，需 debug 或 `release-gauges` 特性）。

### 3.3 已知上游字体基线（本仓暂不修补，单独跟踪）
- `rune-text`：在堆上持有一份 `PingFangUI.ttc` 副本，约 **58.6 MiB**（`61,489,152 B`，路径 `/System/Library/PrivateFrameworks/FontServices.framework/Versions/A/Resources/Reserved/PingFangUI.ttc`）。
- `ratex-unicode-font`：通过 `std::fs::read` 在 `OnceLock` 中持有一份 `Arial Unicode.ttf` 副本，约 **22.2 MiB**（`23,281,664 B`，路径 `/System/Library/Fonts/Supplemental/Arial Unicode.ttf`）。

完整三层基准测试命令与实测表格见[性能与内存基准测试报告](perf-memory-benchmark.zh-CN.md)。
