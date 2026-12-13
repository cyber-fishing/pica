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
