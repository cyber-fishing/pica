# #419 性能与内存基准测试报告（对照 quiet-md）

> 核对日期：2026-12-11。基线提交：`main 8addd10`，优化分支：`feat/issue-419-perf-memory-bench`。
>
> 测试环境：macOS 26.6 (`arm64`)，release profile，单场景独立进程采样。本文同时记录优化带来的下降、平台分配器导致的 RSS 滞留，以及与 `quiet-md` 的剩余差距，不把无头布局帧等同于真实 GPU/swapchain 端到端帧，也不把逻辑缓存预算归零等同于操作系统立即回收 RSS。

---

## 1. 背景与架构差异

Issue #419 要求对照 `quiet-md` 建立固定语料、可一键复现的性能与内存基准套件，并系统性降低 Pica 的大文件编辑延迟与内存占用。

在直接比较数据前，需要明确两者在底层数据模型上的设计取舍：

| 维度 | `quiet-md`（参考基线） | Pica（当前架构） |
| --- | --- | --- |
| UI 引擎 | Rust + GPUI（Zed 框架） | Rust + Rune（声明式节点树 + 虚拟列表 + 增量布局） |
| 核心数据模型 | 内存块树（`fdl_core`） | 单一 CoW `Rope`（`pica-buffer`）+ 单一无损增量 `pica-markdown` CST |
| 文本保真度 | 块结构化序列化 | 严格字节级无损保存（CommonMark 652/652 + 增量/全量 CST 同构） |
| 富媒体能力 | 基础 Markdown 块 | Math (Typst)、Mermaid 异步布局与原生绘制、表格、图片、PDF、大纲、诊断 |

Pica 的目标是**在不放弃无损增量 CST、CoW Rope 与富媒体编辑能力的前提下**，将 100 万字长文档的打字、退格、滚动延迟与进程内存压低到与原生块编辑器同一量级。

---

## 2. 可复现基准套件与语料定义

### 2.1 一键复现命令

```bash
# 生成六组工作台语料，每组使用独立的 release 进程
mkdir -p /tmp/pica-bench
python3 scripts/bench-perf-memory.py \
  --close-wait 3 \
  --json /tmp/pica-bench/results.json \
  --markdown /tmp/pica-bench/results.md

# 使用已编译的同一组 release 驱动重新采样
python3 scripts/bench-perf-memory.py --skip-build --close-wait 10
```

需要更改构建目录时，在编译和采样前设置 `CARGO_TARGET_DIR`。Linux 桌面窗口的完整测量方法见[工作台内存与交互回归](desktop-regression.zh-CN.md)。

基准工具组成：
- `scripts/bench-perf-memory.py`：仅依赖 Python 3 标准库，自动生成确定性合成语料、编译 release 驱动（`crates/pica-ui/examples/perf_memory_bench.rs` 与 `crates/pica-editor/examples/memory_baseline.rs`），并在独立子进程中运行每个场景，避免进程间 allocator 碎片互相污染。
- `crates/pica-ui/src/bench_support.rs`：复现真实 `WorkbenchHost` 生命周期（冷启动 → 打开并渲染首帧 → 100 次连续输入与重排 → 100 次连续退格与重排 → 60 步滚轮滚动 → 关闭全部标签并触发缓存释放），同时记录 `ps -o rss=` 采样、`HeightSumTree` 惰性状态以及 `RichIslandMemoryBudget` 逻辑占用。

### 2.2 固定合成语料（不读取任何用户私人笔记）

| 场景名 | 规模与内容特征 | 重点覆盖 |
| --- | --- | --- |
| `100k_plain` | 107,386 字符（199 KiB，1,102 块），中英混排常规笔记 | 日常中大型文档基线 |
| `1m_long` | 1,089,069 字符（2.08 MiB，549 章节，7,796 块） | 对标 `quiet-md` 100 万字 / 549 章节极限压力 |
| `multi_table_math` | 19,106 字符，40 张多列表格 + 120 处行内/块级公式 + 12 段 Mermaid 流程图 | 富媒体重负荷、异步 Mermaid 与共享数学字体 |
| `multi_image` | 6 张 1920×1080 合成 PNG 大图 | 图像解码缓存、预算约束与关标签回收 |
| `multi_tab_4_notes` | 同时打开 4 篇图文笔记并切换标签 | 多标签常驻工作台 RSS 与关闭后释放 |

---

## 3. 核心优化清单

本轮围绕 5 个方向完成落地，并在基准实测过程中额外根治了 4 处随文档长度线性退化（`O(N)`）的 UI 按键热路径瓶颈：

### 3.1 `pica-editor` 惰性 `HeightSumTree` + `pica-ui` 数学字体跨线程共享
- **惰性 `HeightSumTree`**（`crates/pica-editor/src/pane.rs`、`session.rs`）：将原本在 `attach_pane` 与每次 `integrate` 同步构建/拼接的 `HeightSumTree` 改为 `LazyHeights`（`OnceLock<HeightSumTree>` + `O(1)` CoW `(Rope, SyntaxTree, HeightEstimator)` 快照）。Rune `pica-ui` 视口完全使用虚拟化布局而从不查询 `HeightSumTree`，因此实现**零内存分配、零编辑期拼接开销**；原有调用 `height_at` / `total_height` 等 API 的测试与外部消费者在首次查询时按需构建，行为 100% 等价。
- **数学系统字体进程级共享**（`crates/pica-ui/src/rich_islands/math.rs`）：将原先按 worker 线程独立解析的 `thread_local! { SystemFontResolver }`（每条线程重复载入系统字体，macOS 上含 Arial Unicode 约 23 MiB/线程）改为 `OnceLock<Arc<SystemFontResolver>>`，全进程共享唯一一份字体数据。

### 3.2 `pica-markdown` Green CST 压缩与 `pica-buffer` 扇出调优
- **变长字节编码与更低压缩阈值**（`crates/pica-markdown/src/green/tokens.rs`、`green/blocks.rs`）：`TokenRun` 与 `PackedBlock` 由 `Box<[u16]>` 改为 LEB128 变长 `Box<[u8]>`（短 token 仅占 1 字节），打包阈值分别降至 4 tokens 与 8 bytes；`PackedBlock` 结构体从 ~96–120 B 缩至 40 B（含防 ABA 复用的单调 `u64` ID），改由 `BlockCache` 统一维护弱引用表（懒清理，消除嵌套锁风险）。
- **高频结构瘦身与规范空行驻留**（`crates/pica-markdown/src/green.rs`、`tree.rs`、`red.rs`、`block/mod.rs`）：
  - `GreenChildSummary` 由 24 B 缩至 12 B，`BlockMeta` 由 32 B 缩至 16 B，`Children::Tokens`/`Children::Block` 由 `Arc` 改为 `Box`。
  - 对 1..=4 行纯 LF/CRLF `BlankLines` 进行静态驻留（`OnceLock<[Arc<GreenNode>; 8]>`）。
  - 将 `block_refs` 与 `unclean_blocks` 移至 `SyntaxTree` 上的稀疏排序切片；大文档块压缩阈值由 512 KiB 降至 16 KiB。
  - `pica-buffer` 的 `SumTree` 生产节点最小扇出由 6 提升至 12（最大 24），进一步降低树节点指针开销。
- **正确性保障**：CommonMark 652/652 规范测试、全部增量/全量 CST 同构测试保持 100% 通过。

### 3.3 全进程统一富媒体内存预算协调器（`RichIslandMemoryBudget`）
- 新增 `crates/pica-ui/src/rich_islands/budget.rs`，以默认 **160 MiB** 总上限统一记账图片/媒体、Math 光栅、Mermaid 场景或位图与 PDF 页面缓存（`BudgetAccount` 基于 RAII `Drop` 自动归还字节计数）。
- 为 `pica-workbench::render_queue::RenderCache` 增加 `total_cost()` 与 `trim_to_cost(max_cost)`；当总逻辑缓存接近上限时，按 `Media → Pdf → Mermaid → Math` 顺序自动裁剪 LRU；当全部标签关闭时调用 `release_idle_caches()` 立即清空非活跃缓存并将预算占用归零。

### 3.4 Mermaid 渲染移出 UI 主线程
- 重构 `crates/pica-ui/src/rich_islands/mermaid.rs`：原先在 `view()` 路径同步执行 `rune_mermaid::try_render_drawing`，复杂图表会直接阻塞主线程掉帧。
- `rune::task::spawn("pica-mermaid-worker", ...)` 在后台解析和布局。滚动时推迟提交结果。64 条、32 MiB 的本地缓存仍受共享预算约束。
- 2026-12-13 更新后，常规图缓存 Rune 路径和文字。当前锁定的 `rune-mermaid` 用 `Rc` 持有布局，不能直接跨线程传递。工作线程通过它生成的临时 SVG 提取路径、位置和文字，随后释放 SVG。各分屏复用同一份布局，分别计算适配比例和视口。点击百分比恢复原始大小，点击适配按钮显示全图。
- 当 SVG 超过 1 MiB、路径超过 2,048 条、文字超过 256 行或包含暂不支持的图元时，保留原有 `resvg` 位图路径。单图最长边上限 2,048 像素，直接在像素缓冲区中转换透明度。图表布线仍由 Rune 决定。

#### 2026-12-13 补测（Linux / Xvfb，debug）

使用 [插件架构文档](plugin-architecture-design.zh-CN.md) 的第一张流程图。多图文档将图复制 8 份，在主线程节点中分别加上 0 至 7 的序号，避免相同内容复用缓存。以 `425a31a` 为基线，每次独立启动桌面进程，以实时预览打开文件，固定 `--size 1470x925 --scale 1 --frames 450`。交替开关 Mermaid，每组预热一次，再取 5 次 `/usr/bin/time -f %M` 的中位数，换算为 MiB。

| 文档 | 版本 | 关闭时峰值 RSS | 开启时峰值 RSS | 两组中位数之差 |
| --- | --- | ---: | ---: | ---: |
| 单图 | 基线 | 325.49 | 333.60 | 8.11 |
| 单图 | 原生绘制 | 324.66 | 324.82 | 0.16 |
| 8 张图 | 基线 | 326.71 | 377.84 | 51.13 |
| 8 张图 | 原生绘制 | 326.75 | 330.43 | 3.68 |

差值包含进程启动和渲染波动，尤其单图的 0.16 MiB 处于测量噪声范围内。该补测只用于比较同机、同文档下的峰值，缓存字节估算与 macOS 发布版占用需要分别验证。

### 3.5 基准实测发现并消除的 4 处 `O(N)` UI 按键瓶颈
在完成上述底层优化后，首次运行 100 万字工作台基准时，我们定位到主线程单次按键仍耗时 ~46 ms，遂一并根治：
1. **状态栏词数全量拷贝**（`usage_stats.rs`、`workbench_chrome/mod.rs`、`workbench_host/poll.rs`）：原先在 `view()` 内对 >1M 文档执行 `doc.text().to_string()` 并重算全文字数；改为只读缓存最新值，对 >64 KiB 文档的词数与媒体嵌入扫描施加 400 ms 防抖。
2. **大纲面板非虚拟化**（`workspace_search.rs`）：549 章节文档原先每帧构造 2,662 个布局节点；章节数 > 64 时切换为 `.virtual_rows(...)`，`1m_long` 峰值布局节点降至 **850**。
3. **虚拟行高估计版本键过细**（`view/document.rs`）：`est_version` 原先绑定文档 `revision`，导致每次单字符编辑都触发全量 7,796 块行高重扫；改为绑定 `(doc_id, block_count, ...)`。
4. **文档级元数据重复扫描**（`view/document.rs`、`state.rs`、`view/leaves.rs`、`pica-markdown/src/glossary.rs`）：普通段落输入时通过 `can_reuse_doc_meta(...)` 直接复用 `GlossaryIndex` 与公式编号表，并对 `collect_math_block_numbers` 与 `GlossaryIndex::extract` 增加叶块/无脚注快速跳过路径。

---

## 4. 实测数据与对比结果

### 4.1 `pica-markdown` Green CST 内存前后对照（Release `memory_baseline`）

| 语料 | 原文大小 | 优化前 (`8addd10`) Green 字节 (B/source-byte) | 优化后 Green 字节 (B/source-byte) | 降幅 |
| --- | ---: | ---: | ---: | ---: |
| `rich_10_mib` | 10,485,760 B | 80,820,388 B (**7.71**) | 38,303,379 B (**3.65**) | **-52.6%** (-42.52 MB) |
| `500_tables` | 148,577 B | 3,385,184 B (**22.78**) | 232,800 B (**1.57**) | **-93.1%** (缩小 14.5 倍) |
| `dense_cjk_emoji` | 270,000 B | 1,957,544 B (**7.25**) | 878,504 B (**3.25**) | **-55.1%** |
| `single_block_edits` | 2,490,368 B | 1,900,966 B (**0.76**) | 1,245,547 B (**0.50**) | **-34.5%** |

`rich_10_mib` 的 Green CST 密度从 `7.71 B/source-byte` 降至 **`3.65 B/source-byte`**（低于 4.0 B/byte 目标），表格密集场景降幅达 **93.1%**。

### 4.2 100 万字长文档演进过程与 `quiet-md` 对照（`1m_long`，549 章节）

| 版本 / 对照项 | 文档规模 | 输入 P50 / P95 | 退格 P50 / P95 | 滚动 P50 / P95 | 峰值布局节点 | 打开后 RSS / 峰值 RSS |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| Pica 优化中（CST+惰性树完成，UI `O(N)` 修复前） | ~904k 字符 | 45.88 / 60.54 ms | 46.49 / — ms | 8.10 / 17.14 ms | 2,662 | 93.7 / 133.1 MiB |
| Pica 优化中（大纲虚拟化 + 词数防抖 + `est_version`） | ~904k 字符 | 22.11 / 30.70 ms | — | 2.74 / — ms | 850 | 69.1 / — MiB |
| **Pica 本分支最终实测** | **1,089,069 字符** | **7.14 / 10.71 ms** | **9.06 / 11.80 ms** | **3.54 / 5.25 ms** | **850** | **67.4 / 100.4 MiB** |
| `quiet-md` 公开基线（GPUI + `fdl_core`） | 1M 字符（549 章） | 5.06 / 5.78 ms | 4.99 / — ms | 2.08 / — ms | — | — |

对比可见：
- Pica 在 109 万字超长文档上的单次按键中位延迟从 **45.88 ms** 降至 **7.14 ms**（提速 **6.4 倍**，**-84.4%**），P95 从 **60.54 ms** 降至 **10.71 ms**（**-82.3%**），滚动中位延迟降至 **3.54 ms**（**-56.3%**），完全稳定在 60 FPS（16.67 ms）预算以内。
- 109 万字文档打开后进程 RSS 仅 **67.4 MiB**（相较空载 44.4 MiB 净增仅 **23.0 MiB**），Green CST 仅 **875 KiB**（`0.82 B/char`），且 `height_tree_initialized = false`。

### 4.3 Pica 全场景完整实测表（Release 独立进程，`--close-wait 3`）

| 场景 | 字符数 / 块数 | CST (B/char) | 冷启动 | 打开+首帧 | 输入 P50 / P95 | 退格 P50 / P95 | 滚动 P50 / P95 | 峰值节点 | 空载 RSS | 打开 RSS | 峰值 RSS | 关闭后 RSS | 岛屿预算峰值 → 关闭后 |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `100k_plain` | 107,386 / 1,102 | 1.12 | 47.8 ms | 36.3 ms | 5.35 / 6.50 ms | 5.76 / 7.30 ms | 2.86 / 3.99 ms | 969 | 44.5 MiB | 61.8 MiB | 91.7 MiB | 93.3 MiB | 3.0 KiB → **0 B** |
| `1m_long` | 1,089,069 / 7,796 | 0.82 | 25.8 ms | 83.2 ms | 7.14 / 10.71 ms | 9.06 / 11.80 ms | 3.54 / 5.25 ms | 850 | 44.4 MiB | 67.4 MiB | 100.4 MiB | 110.9 MiB | 0 B → **0 B** |
| `multi_table_math` | 19,106 / 308 | 2.11 | 25.9 ms | 22.2 ms | 8.82 / 10.30 ms | 8.65 / 10.37 ms | 3.70 / 5.67 ms | 1,421 | 44.4 MiB | 78.2 MiB | 112.9 MiB | 106.0 MiB | 15.0 MiB → **0 B** |
| `multi_image` | 904 / 38 | 5.87 | 35.2 ms | 19.8 ms | 4.20 / 5.14 ms | 4.77 / 5.62 ms | 0.18 / 0.84 ms | 508 | 44.4 MiB | 81.0 MiB | 94.1 MiB | 94.3 MiB | 13.3 MiB → **0 B** |
| `multi_tab_4_notes` | 1,176 / 52 | 12.02 | 30.4 ms | 17.3 ms | 6.21 / 8.65 ms | 7.67 / 11.75 ms | 0.22 / 0.88 ms | 610 | 44.5 MiB | 65.7 MiB | 70.9 MiB | 67.0 MiB | 2.2 MiB → **0 B** |

所有 5 个场景均满足：
- `height_tree_initialized == false`（`pica-ui` 零 `HeightSumTree` 开销）；
- `island_budget_limit_bytes == 167,772,160`（160 MiB 硬上限）；
- 关闭全部标签后 `island_budget_after_close_bytes == 0`（全部媒体、公式、Mermaid、PDF 缓存干净释放）。

---

### 长图文补测（2026-12-13，Linux x86_64）

`album.md` 含 80 张内容各异的 1920 × 1080 PNG 和 1,122 个顶层块。用同一工作区、同一份文档对比 `3a91b3f` 和本次修改。每版用独立的 release 进程运行三轮 `perf_memory_bench <工作区> --close-wait 1 album.md`，下表取各项中位数。运行 `python3 scripts/bench-perf-memory.py --close-wait 1 --json /tmp/pica-bench.json` 可生成包含该语料的完整基准。

| 观测项 | 修改前 | 按视口加载 |
| --- | ---: | ---: |
| 空窗口 RSS | 63.27 MiB | 63.37 MiB |
| 打开并等待首屏加载后 RSS | 189.57 MiB | 81.74 MiB |
| 关闭全部标签 1 秒后 RSS | 133.78 MiB | 91.37 MiB |
| 关闭后富媒体缓存计费 | 0 B | 0 B |
| 连续输入帧 P50 | 4.18 ms | 2.49 ms |
| 快速滚动帧 P50 | 1.10 ms | 1.40 ms |

长文随 Rune 的虚拟列表加载当前屏幕附近的顶层块，分屏合并各自需要的范围。连续滚动时合并中间请求，停下约 45 ms 后同步最终范围。离屏图片可释放，已加载的音视频播放器保留播放状态。读取中的文件与等候解码的图片共用 4 个名额，另有最多 4 个解码任务。短文仍整篇加载，单个顶层块里密集排列的多图仍按块请求。

另在 Linux 虚拟桌面上核对首屏、跳到文末和返回开头。旧版在文末仍显示第 80 张图的加载提示，修改后两端图片均能显示。快速滚动帧中位耗时增加约 0.30 ms。滚动刚结束时的缓存计费尚未涵盖随后才加载的图片，因此本表不把该读数当作缓存峰值。关闭后 RSS 仍比空窗口高约 28 MiB，需继续区分字体、布局、分配器等占用。以上结果仅适用于本次 Linux 环境。

## 5. 局限与后续优化空间

为保持评测客观，明确记录当前仍存在的差距与采样边界：

1. **与 `quiet-md` 的剩余延迟差距**：在 100 万字文档上，Pica 当前输入 P50 `7.14 ms`（`quiet-md` `5.06 ms`）、退格 P50 `9.06 ms`（`quiet-md` `4.99 ms`）、滚动 P50 `3.54 ms`（`quiet-md` `2.08 ms`）。主要剩余开销来自每帧声明式重建整套工作台外壳（chrome + 侧栏 + 视口内文本重新整形），而非 `pica-markdown` 增量解析本身；后续可通过 Rune 子树 memoization 与段落级 shaping 缓存继续下探至 `< 4 ms`。
2. **macOS `libmalloc` RSS 滞留现象**：在 `multi_table_math`（峰值 `112.9 → 106.0 MiB`）与 `multi_tab_4_notes`（`70.9 → 67.0 MiB`）中关闭标签后 RSS 可见回落，但在 `100k_plain` / `1m_long` / `multi_image` 中尽管 `island_budget_after_close_bytes` 已归零，macOS `libmalloc` 仍会将已释放的堆页保留在进程的空闲页池中供后续复用（3 秒等待不足以触发系统内存压力回收），因此 `ps -o rss=` 不会立即回落到空载水位。这一行为与 `docs/memory-baseline.zh-CN.md` 的观测一致。
3. **无头宿主与真实 GPU 窗口差异**：`perf_memory_bench` 运行在无头 Rune `TestApp` 上，精准测量了文本编辑、增量 CST、虚拟滚动、布局与异步光栅化 CPU/内存开销，但不包含真实 Metal/Vulkan swapchain 纹理、窗口合成器与操作系统 IME 的额外延迟。真实窗口端到端验收应配合真机 GUI 采样补充。

## 本地历史与关标签后的内存

Linux x86_64，Pica release，Xvfb 1200×800，软件渲染。每组重新启动桌面进程，使用独立配置和数据目录。基线为 `12fa9f1`。工作区中依次打开四篇 31 字节的 Markdown 笔记，各输入一个字符、保存、关闭，约 1.4 秒后读取 `/proc/<pid>/status` 中的 VmRSS。压力组预先给每篇笔记准备 40 份约 3 MiB、带不同版本号的历史正文和对应的 v2 索引。全程未打开历史面板。

| 场景 | 关闭第 4 篇后 RSS |
| --- | ---: |
| 基线，无旧历史 | 324.8 MiB |
| 基线，预置 160 份旧历史 | 1253.0 MiB |
| 按需读取，预置相同旧历史，先后两次测量 | 323.1、321.1 MiB |
| 按需读取，无旧历史，另含 3000 篇约 20 KB 的笔记 | 328.1 MiB |

此前首次保存会加载该路径的全部历史正文，再克隆给 UI。现在普通保存只读索引，在长度与哈希均命中时才读取最新正文做去重确认。写入失败时保留待重试的版本。历史面板用索引列出版本，首次预览读取最新两版，点选后只保留最新版本与所选版本。快速切换时跳过已过期的预览请求，保存仍按队列执行。退出面板后释放缓存的正文和差异。隔离的纯内存工作区保留历史供恢复。这组压力测试说明本地历史可以引发跨平台的累积占用，无法直接推断具体 Mac 的内存构成。

单独用同一无头窗口反复打开含 80 张图片的 Markdown，编辑、滚动、关闭共 30 轮。首次空窗为 63.4 MiB，第 11 到 30 轮空闲后 RSS 在 95.0 至 97.4 MiB 之间。30 轮关页后的富内容缓存计数均为 0。这个计数不涵盖字体、布局和分配器保留的内存。

桌面运行时可用 `pica status --json` 观察 `memory` 下的进程 RSS、macOS 物理占用与峰值、UI 历史正文和富内容缓存字节数。平台不支持的进程指标返回 null。各项统计口径有重叠，不应相加。对照启动、开库、保存、关闭文档四个阶段时，应比较同一进程的同一指标。使用 `perf_memory_bench <workspace> --cycles 5 --close-wait 0 <file.md>` 可在同一无头窗口重复开关文档，返回每轮测量的 JSON 数组。`after_rest_rss_bytes` 记录退出动画推进 30 帧、Rune 执行空闲清理后的 RSS。无头基准不包含桌面 GPU 和真实磁盘历史。

---

## 6. #592 三层基准体系与 macOS Release 实测（2026-12-24）

> 测试环境：`macOS-27.3-arm64-arm-64bit`（基线提交 `0ed5c963`），release profile（`lto = "thin"`、`strip = "symbols"`）。根因取证与上游字体基线见[全链路内存基线](memory-baseline.zh-CN.md)。

### 6.1 三层基准命令

```bash
# 1. pica-sync 引擎 Criterion 基准（2,000 文件 × 10 快照）
cargo bench --locked -p pica-sync --bench sync_perf -- --measurement-time 1 --warm-up-time 0.2 --sample-size 10

# 2. 工作台无头套件 + SyncPanelState 启动惰性 + pica-sync 内存基准（支持 --scenarios / --compare）
python3 scripts/bench-perf-memory.py --close-wait 2 --json /tmp/pica-bench-after.json
python3 scripts/bench-perf-memory.py --skip-build --scenarios 100k_plain,sync_baseline --close-wait 1 --compare /tmp/pica-bench-after.json

# 3. 桌面端实进程归因与隔离启动基准
python3 scripts/desktop_memory_bench.py --attach --os-detail
python3 scripts/desktop_memory_bench.py --launch --background --seed-backups 5 --seed-files 500 \
  --desktop-bin target/release/pica-desktop --pica-bin target/release/pica-desktop
```

### 6.2 `SyncPanelState` 启动惰性加载基准（10,000 文件 × 15 快照）

| 阶段 | 耗时 | 快照数量 | 摘要堆内存 | Footprint | RSS |
| --- | ---: | ---: | ---: | ---: | ---: |
| 启动（面板关闭） | 6.4 ms | 0 | 0.0 KiB | 28.1 MiB | 34.6 MiB |
| 打开备份设置 | 31.3 ms | 15 | 3.3 KiB | 28.2 MiB | 34.7 MiB |
| 关闭并 Trim | — | 0 | 0.0 KiB | 28.2 MiB | — |

### 6.3 `pica-sync` 引擎基准

**独立 release 内存采样（10,000 文件 × 15 快照）：**

| 操作 | 耗时 | Δ Footprint | 驻留堆估算 | 峰值 Footprint | 计数 |
| --- | ---: | ---: | ---: | ---: | ---: |
| `count_snapshots` | 8.68 ms | 0.0 KiB | 0.0 KiB | 21.5 MiB | 15 |
| `list_snapshot_summaries` | 23.96 ms | 0.0 KiB | 3.3 KiB | 21.5 MiB | 15 |
| `list_snapshots` | 26.42 ms | 18.8 MiB | 29.6 MiB | 40.3 MiB | 15 |
| `latest_snapshot` | 9.70 ms | 0.0 KiB | 2.0 MiB | 40.3 MiB | 10,000 |
| `plan_backup_unchanged` | 41.06 ms | 944.0 KiB | N/A | 40.3 MiB | 10,000 |
| `backup_incremental_1_file` | 76.38 ms | 304.0 KiB | N/A | 40.3 MiB | 10,000 |
| `plan_sync_clean` | 45.39 ms | 528.0 KiB | N/A | 40.3 MiB | 0 |
| `plan_garbage_collect` | 65.86 ms | 800.0 KiB | N/A | 40.3 MiB | 11 |

**Criterion 基准（`pica_sync_2000x10`，2,000 文件 × 10 快照）：**

| 操作 | 中位耗时 | 置信区间 |
| --- | ---: | ---: |
| `count_snapshots` | 3.90 ms | [3.89, 3.92] ms |
| `list_snapshot_summaries` | 6.04 ms | [6.03, 6.05] ms |
| `list_snapshots` | 6.49 ms | [6.48, 6.49] ms |
| `latest_snapshot` | 4.14 ms | [4.13, 4.16] ms |
| `plan_backup_unchanged` | 9.52 ms | [9.46, 9.61] ms |
| `plan_sync_clean` | 10.47 ms | [10.30, 10.83] ms |
| `plan_garbage_collect_keep_5` | 18.73 ms | [18.35, 19.15] ms |

### 6.4 六场景无头工作台实测（含 P50/P95/P99、`tab_switch` 与 Footprint）

| 语料 / 场景 | 字符数 | CST (B/char) | 冷启动 | 打开+首帧 | 输入 P50/P95/P99 | 退格 P50/P95/P99 | 滚动 P50/P95/P99 | 切标签 P50/P95/P99 | 峰值 RSS | 峰值 Footprint | 关闭后 Footprint | Rest 后 Footprint |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `100k_plain` | 107,386 | 1.17 | 172.4 ms | 41.7 ms | 0.73 / 1.28 / 1.98 ms | 0.69 / 1.83 / 2.09 ms | 0.87 / 1.37 / 2.33 ms | N/A | 151.0 MiB | 96.6 MiB | 96.6 MiB | 96.7 MiB |
| `1m_long` | 1,089,069 | 0.85 | 50.4 ms | 51.9 ms | 3.04 / 5.56 / 5.94 ms | 3.08 / 3.66 / 6.10 ms | 2.88 / 3.72 / 9.31 ms | N/A | 358.5 MiB | 301.9 MiB | 302.0 MiB | 302.0 MiB |
| `multi_table_math` | 19,106 | 2.17 | 48.6 ms | 23.1 ms | 0.92 / 1.26 / 2.03 ms | 0.89 / 1.89 / 1.97 ms | 0.85 / 1.48 / 2.49 ms | N/A | 155.5 MiB | 98.5 MiB | 98.6 MiB | 98.7 MiB |
| `multi_image` | 904 | 5.87 | 51.7 ms | 15.9 ms | 0.68 / 1.11 / 2.26 ms | 0.66 / 1.95 / 2.01 ms | 0.00 / 0.28 / 0.76 ms | N/A | 136.6 MiB | 85.8 MiB | 85.9 MiB | 86.0 MiB |
| `multi_tab_4_notes` | 1,176 | 12.02 | 52.3 ms | 16.7 ms | 0.78 / 1.16 / 2.07 ms | 0.76 / 1.86 / 1.90 ms | 0.00 / 0.25 / 3.20 ms | 0.97 / 1.82 / 4.43 ms | 138.5 MiB | 84.9 MiB | 85.0 MiB | 85.1 MiB |
| `album` | 21,465 | 4.40 | 33.2 ms | 17.7 ms | 1.44 / 2.73 / 2.95 ms | 1.44 / 2.76 / 2.83 ms | 1.33 / 2.03 / 3.24 ms | N/A | 151.7 MiB | 98.7 MiB | 98.8 MiB | 98.8 MiB |

同期 `memory_baseline` Green CST 密度：`rich_10_mib` **3.65** B/source-byte（377.0 ms）、`500_tables` **1.57**（3.7 ms）、`dense_cjk_emoji` **3.25**（4.5 ms）、`single_block_edits` **0.50**（24.5 ms）。`1m_long` 连续输入 P50 `3.04 ms` / P95 `5.56 ms`、退格 P50 `3.08 ms`（均已低于 `quiet-md` 公开基线 5.06 / 5.78 / 4.99 ms），滚动 P50 `2.88 ms`。

### 6.5 隔离桌面端启动归因与产物体积

使用 `desktop_memory_bench.py --launch --background --seed-backups 5 --seed-files 500` 启动隔离 `pica-desktop`（冷启动就绪 **`132.2 ms`**，运行 2 s 后通过 `daemon stop` 干净退出）：

| 指标 | 占用 |
| --- | ---: |
| Physical Footprint | 24.7 MiB |
| Peak Physical Footprint | 26.6 MiB |
| RSS | 86.2 MiB |
| Rich Islands 总计（Media / Math / Mermaid / PDF / Highlight） | 0.0 KiB |
| Sync Panel 快照摘要（预置 500 文件 × 5 快照） | **0 个 / 0.0 KiB** |
| 历史记录 UI 正文 / 已打开文档 Rope + Green CST | 0.0 KiB |
| Rune Image GPU（resident / volatile / tail / textures） | 0.0 KiB / 0.0 KiB / 0.0 KiB / 0 |
| 未归因（Rune / 系统字体 / GPU / 分配器等） | 24.7 MiB |

发布产物体积（`lto = "thin"`、`strip = "symbols"`）：`target/release/pica-desktop` 为 **`99M`**，Mach-O `__TEXT` 段 `98,484,224 B`（98.48 MB，其中 `__text` `77,107,860 B`、`__const` `7,334,216 B`、`__eh_frame` `8,625,624 B`）。
