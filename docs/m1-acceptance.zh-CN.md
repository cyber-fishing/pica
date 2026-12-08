# M1 诊断与性能验收记录

> 范围：对应架构 §14 的 M1 收尾。本文记录实现边界、固定回归套件和本机实测，不把单次本机基准当作跨机器性能保证。

## 1. 诊断分层与宿主边界

`pica-markdown` 继续只读取同一份无损 Green/Red CST、`ReferenceIndex` 和 resolved inline CST：

- `VMD003` / `VMD004` 检查 resolved inline CST 中未被 Code Span / Inline Math 匹配的 `BacktickRun` / `DollarRun`，不另写 `$`、反引号扫描器，也不改变 CommonMark 的合法正文语义。
- 转义内容、已匹配定界符、链接目标和 raw literal 不进入该检查；`$` 后直接跟 ASCII 数字时按货币正文处理，覆盖 `$100`、`$200` 等合法输入。
- 两类行内警告各提供一个 `EscapeInlineDelimiter` QuickFix：只在该 run 前插入 `\`。修复仍通过普通 `Transaction` 执行，可撤销。

LaTeX、Mermaid 和本地资源是 **workspace 宿主适配层**，不是第二套 Markdown 前端：

| 编码 | 实现边界 | 坐标与安全契约 | QuickFix |
| --- | --- | --- | --- |
| `VMD201` | `pica-workspace` 将 `MathBody` 交给 `ratex-parser` | 去除 CST `ContainerPrefix`、规范化 CRLF/CR，并把每个 UTF-8 边界映回真实 `BufferOffset` | 不猜测数学语义，不自动改写 |
| `VMD202` | `pica-workspace` 只将 info string 为 `mermaid` 的 `CodeBody` 交给 `mermaid-rs-renderer` | 结构化行列映射到块内真实位置；不提供通用安全修复 | 不自动改写 |
| `VMD203` | 从 resolved CST 的 Link/Image/Destination 和 reference definition 提取目标 | 只查本地相对目标；剥离 query/fragment、百分号解码、词法规范化，并执行 workspace/symlink 沙箱检查 | 不擅自创建、删除或重定向资源 |

`VMD203` 跳过外部 URI、锚点、绝对/根相对路径和空目标。链接与普通图片目标只读取元数据；`![]()` embed 的目标额外读取文件头部（至多 64 KiB，ISO BMFF 另读至多 4 MiB 的 `moov`）做内容探测，内容既非图片也非音视频时给出 `issue=media_mismatch`（ADR 0004）。探测结果按 (真实路径, 长度, mtime) 缓存，未变化的文件不会在每个文档版本重复读取；长度与 mtime 都不变的改写是已知的新鲜度限制。不写文件。缺失、越出工作区、符号链接逃逸或无法检查的目标均给出诊断。

前台 `WorkspaceSession::diagnostics` 只计算结构/语义诊断与 lint。`AnalysisSnapshot` 以低成本克隆不可变 `Rope` / `SyntaxTree`，把行内目标提取、LaTeX/Mermaid 解析和资源 I/O 一起放到后台。UI 仅在文档仍为同一 `revision` 时合并结果并发出 `DiagnosticsChanged`；过期任务不得覆盖新文本的诊断。CLI/MCP 的 `diagnostics_with_resources` 同步执行同一快照检查。

## 2. 缓存与增量结构

结构诊断缓存由所有同源增量树共享：

- 块缓存键包含 `Arc<GreenNode>` 身份、`reference_epoch` 和文档首个换行风格（None/LF/CRLF/CR）。
- entry 保留 key 节点的 `Arc` 并用 `Arc::ptr_eq` 再校验，防止地址复用造成假命中。
- 未触及块移动后，命中结果会 rebase 诊断 span、owning block、全部 QuickFix edits 和引用事实；不是只移动诊断本身。
- 首个换行风格进入键，避免未闭合块 QuickFix 沿用旧文档的 LF/CRLF 上下文。定位后通过 `TextSource::slice` 读取两个字节，因此 CRLF 跨 Rope chunk 也可区分。
- 同一不可变文档根另有一条完整结果缓存，保证重复查询不因有界块缓存的顺序淘汰而退化为全篇重算。
- 属性测试继续逐字段比较增量与全量的 Green Tree、`ReferenceIndex`、`DiagnosticSet`；缓存不能改变可观察结果。

文档根的顶层 children 和 `BlockMeta` 使用持久 `SumTree`。增量 reparse 只 splice 被替换区间，块定位和根拼接为 `O(log N + M)`；普通非根 GreenNode 仍保留扁平 child array。#129 起 Red 遍历、Green 结构相等与 Hash 通过 `children_iter()` 直接读取持久索引；根节点的扁平 `children()` 仅是显式兼容入口，热路径不再物化重复数组。完整 RSS/VmHWM 对照见 `memory-baseline.zh-CN.md`。

## 3. 固定基准与复现

基准命令：

```bash
cargo bench -p pica-buffer --bench buffer --locked -- \
  --measurement-time 1 --warm-up-time 0.2 --sample-size 10
cargo bench -p pica-markdown --bench markdown --locked -- \
  --measurement-time 1 --warm-up-time 0.2 --sample-size 10
```

环境：Linux，Rust 1.98.1。语料固定为 10 MiB 富 Markdown、500 张表格、100 KiB 单行、50 层容器，以及高密度 CJK/Emoji/组合字符/公式/code。单次替换的 clone/setup 由 Criterion `iter_batched` 排除。

### 3.1 Buffer

| 操作 | 实测 |
| --- | ---: |
| 10 MiB `Rope` 构建 | 11.290 ms |
| 中部单字符替换 | 13.814 µs |
| 尾部单字符替换 | 6.5314 µs |

### 3.2 Markdown

| 语料/操作 | 时间 | retained Green CST | B/source-byte |
| --- | ---: | ---: | ---: |
| 10 MiB 全量块解析 | 583.27 ms | 233,030,192 bytes | 22.223 |
| 10 MiB 中部单键增量 reparse | 898.07 µs | — | — |
| 同一不可变根 warmed diagnostics | 203.65 ns | — | — |
| 500 张表格全量块解析 | 8.8330 ms | 4,072,920 bytes | 27.415 |
| 100 KiB 单行全量块解析 | 390.26 µs | 384 bytes | 0.004 |
| 50 层嵌套容器全量块解析 | 19.900 µs | 10,032 bytes | 86.483 |
| 高密度 CJK/Emoji 全量块解析 | 6.5047 ms | 2,727,544 bytes | 11.133 |

内存数值是分配模型计数，包含 GreenNode、Arc header、child arrays、持久根 SumTree 和已初始化的扁平数组，并对共享节点去重；不包含 Rope、BlockMeta、Red 视图及 lazy inline/diagnostic caches。它不是进程 RSS。

上表是 2026-11-25 验收当时的历史值，保留原文不动。**当前值见下表**：2026-12-01 的 `b28065d` / `1f33298` 把 Green 的 token / block 存储改为紧凑无损记录后，同一语料（基准文件自 `0bb2fe0` 起未改动）、同一统计入口 `SyntaxTree::green_memory_bytes` → `retained_bytes`（仍对共享节点去重）在 2026-12-07 的本机复测为：

| 语料 | 2026-11-25 B/source-byte | 2026-12-07 B/source-byte | 当前 retained Green CST |
| --- | ---: | ---: | ---: |
| 10 MiB | 22.223 | **7.718** | 80,925,154 bytes |
| 500 张表格 | 27.415 | **22.784** | 3,384,920 bytes |
| 100 KiB 单行 | 0.004 | 0.003 | 336 bytes |
| 50 层嵌套容器 | 86.483 | **72.552** | 8,416 bytes |
| 高密度 CJK/Emoji | 11.133 | **7.908** | 1,937,544 bytes |

数值下降来自表示变化，不是统计口径放宽：复测命令是 `cargo bench -p pica-markdown --bench markdown --locked -- --measurement-time 1 --warm-up-time 0.2 --sample-size 10`，与验收时相同。**判定不变：预算仍未达到**（目标是 `≤ 4 B/char`，且 `B/char` 与 `B/source-byte` 在 CJK 文本中不能混同；即使按 byte 计，四项语料仍高于 4）。当前值与缺口跟踪见 [Pica 核心契约](core-contract.zh-CN.md) §5.3 与 G-3。

### 3.3 10 MiB 语料 7.718 的构成（2026-12-07）

G-3 的关闭标准要求“给出按节点种类的分解”。分解用一次性探针在 `pica-markdown` 的 `green.rs` 内按 `retained_bytes` 同一模型遍历得到，**与官方指标 `green_memory_bytes()` 逐字节相等**（80,925,154）；探针未入库。完整表格与三个优化方向的上限见 [Pica 核心契约](core-contract.zh-CN.md) §5.4。

| 存储类别 | 字节 | B/source-byte | 占比 |
| --- | ---: | ---: | ---: |
| 文档根块索引 `SumTree<BlockMeta>` | 24,144,256 | 2.303 | 29.8% |
| 节点自身（455,907 × 48 = `Arc` 头 16 + `GreenNode` 32） | 21,883,536 | 2.087 | 27.0% |
| 子存储（packed block 的 words / `Many` 数组） | 34,897,362 | 3.328 | 43.1% |
| 合计 | 80,925,154 | 7.718 | 100% |

结论：开销集中在**每个顶层块的固定成本**，不在 token 表示。该语料有 373,011 个顶层块（平均每 28.1 字节文本一个），索引实测每块 64.7 字节（叶子项 `BlockMeta` 32 + `GreenChildSummary` 24 = 56，其余约 8.7 是内部节点与 `Vec` 开销），每个节点固定 48 字节。

- `BlankLines`（单个换行符）占顶层块的 44.4%，自身 7,957,536 字节（精确），按比例分摊的索引份额约 10,730,737 字节（估算），合计约 18.7 MB = 1.78 B/source-byte、占总量 23.1%，而它只占源文本的 1.58%。
- packed block 全部挂在 `Table` / `List` / `Paragraph` / `FencedCodeBlock` 四类内容块上（165,782 个，每块 174.5 字节）。

**为什么 4 B/source-byte 在现有架构下达不到**：目标要求省掉 38,982,114 字节（48.2%），而三个方向的上限合计只有 30,458,917 字节（37.6% → 4.813），且每一个都是设计变更（`BlankLines` 合并改顶层块边界语义；去 `Arc` 头触碰 12 处指针身份依赖；`GreenChildSummary` 是 `pica_buffer::SumTree` 的通用 `Summary`）。这三个方向在契约里记为 G-17，留待单独决策。**预算判定仍为未达。**

## 4. 验收结论与未达项

- 10 MiB 单键 **增量 reparse 已达到 `< 1 ms`**；这是核心 reparse 数据，不等同于完整 UI 帧或首屏时间。
- 重复结构诊断查询和固定形状回归基准已经建立，可持续比较退化。
- **富 Markdown 的 CST 内存目标未达到。** 架构目标写作 `≤ 4 B/char`，基准输出采用更宽松的 `B/source-byte` 分母；两者不能在 CJK 文本中混同。即使按 byte 计算，10 MiB 富 Markdown 在验收当时为 22.223、500 张表格为 27.415，显著高于 4；紧凑记录之后的当前值为 7.718 与 22.784（见 §3.2），仍然高于 4。
- 全量块解析 583.27 ms 也不能替代“10 MB 首屏 `<100 ms`”的 UI 验收；后者需要懒加载与真实首屏管线测量。
- 因此不得将本轮描述为“全部性能预算通过”。后续需要单独优化富语法节点的表示/分配，并用同一公开统计口径复测；不得通过排除已存在的 CST 开销、删减语料或弱化断言制造达标。

2026-11-25 的最终代码已执行 `cargo test --workspace --locked -- --test-threads=1` 并以 0 退出：CommonMark 官方 652/652、无损重建、增量/全量属性等价、诊断缓存坐标 rebase、CRLF 跨 chunk、CJK/Emoji、资源沙箱及 UI revision 回写均通过；2 个需要本机 Pandoc 3.x 的 real-pandoc 测试按既有条件标记 ignored，未伪称执行。`cargo clippy --workspace --all-targets --locked -- -D warnings`、`cargo clippy -p pica-ui --no-default-features --all-targets --locked -- -D warnings` 与 `cargo test -p pica-ui --lib --no-default-features --locked -- --test-threads=1`（181 个测试）也通过。既有 `proc-macro-error2` future-incompatibility 提示不影响本轮结果，未在本 issue 修改。
