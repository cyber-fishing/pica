# M4 多 Pane 与直绘工作台验收记录

> 范围：对应架构 §14 的 M4。本文记录当前 GPUI 工作台的实现边界、固定回归和本机 release 实测。功能回归通过不等于全部性能预算通过；GPUI 测试平台使用固定宽度 test shaper，数字不是生产 GPU/字体栈的基准承诺。

## 1. 多 Pane 与共享文档

工作台支持最多四个横向编辑 Pane（`MAX_PANES`）。`cmd-\` 在当前 Pane 右侧新开一个 Pane 并打开当前视图，达到上限后改为切换到下一个 Pane；`cmd-alt-right` 循环切换焦点，`cmd-shift-w` 关闭当前 Pane；View 菜单提供同样命令。

- 同一文件的多个 `EditorView` 共享唯一 `DocumentSession`、`Rope`、增量 CST、undo/saved revision。每次提交仍由 `DocumentSession` 广播 `TextEdit`，调整所有 Pane 的 selection/marked range/scroll anchor。
- `open_split` 通过 `attach_pane_from` 克隆源 Pane 的 projection、selection、scroll anchor 和持久高度树，此后各 Pane 独立演化。每个视图仍有自己的 `PaneId`、`FocusHandle`、`EntityInputHandler` 和单一 `EditorCanvasElement`。
- 每个 Pane 各有独立 tab strip 和活动文档。查找栏、状态栏、Problems、Outline 和链接打开跟随事件实际来源 Pane；相对链接不会误用另一 Pane 的当前文件。PDF 链接“旁边打开”优先用已显示该 PDF 的 Pane，其次是来源右侧的 Pane，再其次左侧的 Pane；只有单 Pane 时才在左侧新建。
- 拖放：侧栏文件树中的 Markdown/PDF 行可拖到任意 Pane 的 tab strip（落在某个 tab 前或末尾，已在该 Pane 打开则移动并激活）或 Pane 正文。正文分三个落点：左/右各约 25% 宽度为边缘区，在该侧新开 Pane；中间区在本 Pane 打开。高亮显示结果实际占据的区域（边缘为半个 Pane，中间为整个 Pane）；已达 Pane 上限时边缘区退化为本 Pane。文件夹和其他文件不可放置。tab 拖到 Pane 正文遵循同样规则（中间=移动到该 Pane，边缘=移入新 Pane）；移走最后一个 tab 会关闭空出的 Pane；Pane 的唯一 tab 拖向自身无效果。PDF tab 保留同一个 `PdfView`（页码与缩放）。Finder 的 `ExternalPaths` 仍由编辑器处理（插入链接/导入图片），不触发该覆盖层。
- 关闭共享文档的一个 tab 不关闭仍被另一 Pane 使用的 session，也不重复提示同一个脏 Rope。关闭整个 Pane 时，只对不会在任何剩余 Pane 中继续打开的脏文档执行 Save All/Discard/Cancel 保护。
- 干净外部重载替换该文档在所有 Pane 中的 `DocumentId` 和 `EditorView`；旧 session 移除，焦点视图仍可继续输入。跨 Pane 的 dirty 文档列表和磁盘刷新按文档去重。

## 2. DirtyFlags、投影缓存与虚拟化边界

当前脏位为 `CARET`、`SELECTION`、`SCROLL`、`LAYOUT`、`THEME`、`DIAGNOSTICS`：

- caret-only prepare 直接复用上一 `PreparedFrame`，不 shape、不重建布局。
- selection 只重建受 reveal 影响的 `DisplayMap`/几何；layout 键包含 GreenNode 身份、宽度、主题 epoch、fold 状态和 reference epoch。
- 每个 EditorView 保留另一投影的不可变 map 与可见块布局缓存。只有 `(policy, revision, reveal ranges)` 全部一致时才直接恢复；编辑或选区变化后必须重建，旧 map 只提供 GreenNode identity 相同的 fold candidate。缓存键继续防止旧宽度、主题或 fold 布局被误用。
- 相同 `HeightEstimator` 不再重建/重标整棵高度树；真正宽度变化仍以 `width_epoch` O(1) 派生 Stale，并通过各 Pane 的 `ScrollAnchor` 补偿。
- `HeightSumTree` 按垂直位置双向定位可见顶层块。块内 paint 对排序行做两次 `partition_point`，只绘制与视口相交的行；屏外 math/media 原子图像跳过 paint。
- 超过 4,096 字节的逻辑行仍按 grapheme-safe chunks shaping；超过 4 KiB 的行或超过 256 KiB 的代码体不提交 Tree-sitter 解析。

**边界**：块内目前完成的是可见行 paint 虚拟化，不是完整的离屏行 lazy shaping。首次精确测量一个超大块仍可能需要布局该块；不得把这项优化描述为所有块内行均已惰性排版。`DisplayMap::folds_in` 在空 fold 块上会在范围边界停止，不再为每个可见块扫描到文档末尾。

## 3. 诊断、QuickFix 与后台搜索

- EditorView 缓存当前 revision 的 `DiagnosticSet`。`DocumentChanged` 同时失效布局和诊断；后台 `DiagnosticsChanged` 只失效诊断，不重建 map 或 shape 文本。空到空的后台结果不制造额外重绘。
- `WorkspaceModel` 按 `(DocumentId, Revision)` 共享结构/语义/lint 的本地诊断结果；多个 Pane、Problems 和状态栏不重复执行同 revision 的全文档 lint。QuickFix 应用前仍重新计算当前诊断并核对 revision/action，不使用显示缓存绕过保护。
- 诊断 span 通过选区使用的同一 buffer→display→shaped 几何映射生成逐行 wavy underline，由同一个 `EditorCanvasElement` 直绘；Error/Warning/Info 使用不同主题色。零宽或被预览完全隐藏的源码 span 不伪造可见下划线，Problems 仍保留详情和修复入口。
- Problems 已覆盖详情展开、精确源范围定位、单诊断多策略 QuickFix、批量 lint 修复、原子事务与一次撤销恢复。CRLF + CJK/Emoji 回归同时检查波浪线随修复消失、随撤销恢复；后台数学/资源诊断在同 revision 到达后进入 Source 画布。
- 全局搜索已在 `background_executor` 上消费不可变 `WorkspaceSnapshot`。query generation 防止旧搜索覆盖新搜索，打开文档 revision 复查防止过期文本结果发布；本轮未重写该管线。

## 4. 固定回归

```bash
cargo test -p pica-editor --test session --locked -- --test-threads=1
cargo test -p pica-ui --test split_panes --locked -- --test-threads=1
cargo test -p pica-ui --test view --locked -- --test-threads=1
cargo test -p pica-ui --test shell --locked -- --test-threads=1
```

覆盖共享文本/独立选区与滚动、分屏克隆后分离、独立 tabs、脏文档关闭保护、双视图外部重载、未修改投影往返零 shaping，以及 revision/reveal 变化后不得恢复过期 map。

显式性能验收：

```bash
cargo test -p pica-ui --test m4_performance --release --locked -- \
  --ignored --nocapture --test-threads=1
```

该测试默认 ignored，只应显式运行。每项预算都打印 `PASS`/`MISS`，最后对任何 MISS 断言失败；不得删除预算、缩短语料或放宽断言来制造通过。

## 5. 2026-11-25 本机 release 实测

环境：Linux，Rust 1.98.1，GPUI 固定宽度 test shaper。语料为 50,000 个含 CJK/Emoji 的段落和 50,000 个空行，共 100,000 行；它不是 10 MiB 语料，不能替代 M1 的 10 MiB 基准。以下为同一次运行的实际输出：

| 操作 | 实测 | 预算 | 结果 |
| --- | ---: | ---: | --- |
| 100k 行打开命令（disk + parse） | 680.570 ms | 100 ms | **MISS** |
| 打开 + 首个可交互帧 | 845.564 ms | 100 ms | **MISS** |
| Live → Source command | 0.006 ms | 5 ms | PASS |
| Live → Source command + frame | 0.351 ms | 5 ms | PASS |
| Source → Live cached command | 0.002 ms | 5 ms | PASS |
| Source → Live cached command + frame | 0.220 ms | 5 ms | PASS |
| Source 滚动到末尾 / 顶部 / 中部 | 0.452 / 0.065 / 0.376 ms | 8.333 ms | PASS |
| Live 滚动到末尾 / 顶部 / 中部 | 0.633 / 0.413 / 0.286 ms | 8.333 ms | PASS |
| 双 Live 分屏两帧中的较慢者 | 0.350 ms | 8.333 ms | PASS |
| 混合模式分屏投影帧 | 0.308 ms | 8.333 ms | PASS |
| 混合模式分屏 window resize | 0.391 ms | 8.333 ms | PASS |
| caret-only prepare（零 shaping） | 0.001 ms | 0.100 ms | PASS |

## 6. 结论与未达项

- 多 Pane、诊断交互、可见块/可见行虚拟化、超长行防护及模式/滚动/分屏/resize/caret 的固定测试已落地；上述交互帧预算在本次测试宿主中通过。
- **100k 行首次打开和首屏 `<100 ms` 未达到。** 当前打开仍同步执行完整 `SyntaxTree::parse`，首个 Live map 也需为顶层块建立 fold candidate；上述 release 运行最终因这两项 MISS 以非零状态退出。
- 本轮不把 M4 描述为“全部性能目标已通过”，也不宣称完成 10 MiB 首屏或完整块内 lazy shaping。后续首屏工作需要在保持同一 CST、增量等价和单一 Rope 真相的前提下优化/分阶段调度解析与投影，并用同一公开口径复测。
- **后台分阶段打开（#116）。** 用户经侧栏、Quick Open、菜单或搜索结果打开 ≥ 128 KiB 的 Markdown 时，文件读取、解码与完整 `SyntaxTree::parse` 在后台线程完成（核心契约不变，没有半棵 CST）；标签栏显示可取消的“正在打开…”条目，期间其他标签、Quick Open 与既有编辑器保持可交互，完成后原子注册并挂载编辑器。打开中的文档没有 `DocumentId`，因此不会被保存、自动保存或编辑；取消、解码失败都不留下任何文档或编辑器。上表的 100 ms 预算仍按同步命令口径度量，未被放宽；首个 Live map 仍在前台建立，“可交互首帧”与“完整 Live 就绪”尚未分别度量，也没有真实字体栈验收，这两项仍是未达项。
