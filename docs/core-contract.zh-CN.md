# Pica 核心契约

> 核对基线：`main` 的 `a2e5b4e`（2026-12-11，纯 Rune 桌面宿主，19 个 Workspace Crate）。
> 性质：本文是**规范性文档**，明确定义「核心是什么、核心必须保证什么、哪些属于官方插件、当前真实性能指标与开放缺口」。

---

## 1. 核心范围与插件边界

### 1.1 全部可选插件关闭后的核心能力

Pica 的官方插件位于 `crates/pica-workbench/src/plugins.rs`（共 **16 个**）。全新安装时，除 `backup_sync`（嵌入式本地备份）默认开启外，其余 15 个插件默认关闭；即便把全部 16 个插件全部停用，以下核心能力必须始终完整可用：

| 能力 | 核心保证 | 入口 |
| --- | --- | --- |
| 启动与工作模式 | 紧凑键盘启动器（新建随手记 / 打开工作区 / 最近项目 / 单文件模式） | 启动窗口、菜单、系统托盘 |
| 目录与文件浏览 | 左侧文件树、画廊/列表文件夹页、`.gitignore` / `.picaignore` 感知 | 侧栏、位置栏 |
| 文档生命周期 | 打开 / 新建 / 另存 / 关闭 Markdown；同文件全局单实例 `DocumentSession` | 菜单、标签栏、Quick Open |
| 三模态视图 | `源码`（带行号）/ `实时预览`（定界符折叠）/ `只读`（锁定防误触） | 顶栏三段切换、快捷键 |
| 基础与结构编辑 | 键入、删除、智能成对输入与选区包裹、剪贴板、IME 组合态冻结、Undo/Redo、标题/加粗/斜体/高亮/代码/删除线/列表/引用/任务勾选/围栏自动配对、基础 2D 表格输入 | 编辑器、`pica-editor::commands` |
| 查找与导航 | 单篇查找替换（大小写/全词/正则）、Quick Open、前进/后退、重开关闭标签、最多 4 窗格分屏与跨分屏复用已有标签 | 查找栏、工作台 |
| 持久化与恢复 | 原子写盘（保留 CRLF/LF/BOM）、外部修改监听与冲突对比、自动保存、本地历史快照与崩溃恢复 | 保存、文档位置栏「历史」 |
| 基础本地图片 | 独立成段的本地图片有界解码显示与尺寸重写 | 编辑器 |
| 外观与排版 | 浅色/深色/跟随系统、非绿色预设、侧边栏样式工坊、`DocumentStyleSheet`、自定义快捷键、中英文双语 | 设置页 |
| 反馈与后台任务 | 屏幕中上方瞬时微提示、右下角长耗时进度与告警、紧凑带 `TaskActor` 任务中心 | 顶栏下方、状态栏右下角 |

### 1.2 明确归属官方插件的能力

核心不得因下列 16 个官方插件（分属 5 组）的停用而影响文本编辑、保存与撤销：

- **写作增强**：`formatter`、`code_highlighting`、`mermaid`、`math_preview`、`table_operations`、`markdown_checks`
- **浏览与资源**：`pdf_reader`、`media_preview`、`note_media`、`workspace_tools`
- **导出与发布**：`document_export`、`site_publishing`
- **备份与外部连接**：`backup_sync`（唯一默认开启）、`github`、`feishu`
- **Agent 协作**：`agent_review`

> 注：面向用户的旧 Git 面板插件已移除，由 `backup_sync`（`pica-sync`）取代；`pica-git` 仅作为 `site_publishing` 与 `pica publish-site` 的内部推送引擎存在。当前无 UI 的 `pica-cli` / `pica-mcp` 尚未统一读取 `[plugins]` 开关（见缺口 `#422`）。

---

## 2. 用户可感知的核心不变量

| 编号 | 不变量 | 含义 |
| --- | --- | --- |
| C-1 | 单一文本真相 | 文档内容唯一存于 `Rope`。同文件在全部分屏与窗口共享一个 `DocumentSession`，任何修改都是原子 `Transaction`。 |
| C-2 | 逐字节无损保存 | 落盘字节等于 `Rope` 字节，原样保留 CRLF/LF、BOM、未触碰空白与定界符。 |
| C-3 | 单一语法前端 | 全产品共用 `pica-markdown` 同一棵增量无损 CST，不引入第二套 Markdown 解析器或正则预处理。 |
| C-4 | 增量与全量等价 | 增量重解析得到的 Green 树、`ReferenceIndex`、`DiagnosticSet` 与全量重解析逐值一致。 |
| C-5 | 强类型坐标不越层 | 核心与渲染统一使用强类型 `BufferOffset` 配合按视口懒加载的 `ViewportProjection` 块级投影；UTF-16 仅出现在系统 IME 边界。 |
| C-6 | 全操作可撤销 | 所有用户编辑与格式化、本地历史恢复、已打开笔记的媒体链接改写均走 `Transaction` 支持 `Mod+Z`。 |
| C-7 | 输入与 IME 安全 | 围栏/公式自动配对与成对符号输入在 IME 组合态下完全冻结。 |
| C-8 | 插件停用零退化 | 停用任一官方插件不改变文本内容、编辑、撤销与保存，增强块平滑回退为可读可编辑的源码。 |
| C-9 | 零主线程自旋与卡死 | 后台任务与异步解码仅在工作线程完成时唤醒 UI；严禁在 `poll()` 中同步调用 `Waker`，静止态实现零空闲重绘。 |
| C-10 | 离线可用 | 核心打开、编辑、查找、保存、导航与本地备份不依赖网络。 |

---

## 3. 结构与验证契约

### 3.1 核心边界
- 领域核心（零 UI 依赖）：`pica-buffer → pica-markdown → pica-editor → pica-workspace`
- 应用核心（零 UI 依赖）：`pica-workbench`
- 唯一桌面宿主：`pica-ui` + `apps/pica-desktop`（Rune only，零 GPUI，全工作区 `unsafe_code = "forbid"`）
- 依赖边界由 `scripts/check-boundaries.sh` 自动守护。

### 3.2 必过门禁
```bash
./scripts/check.sh                     # fmt + clippy(-D warnings) + default & --no-default-features tests + boundaries
python3 scripts/pica-visual-check.py --build  # 8 场景真实 GPU 渲染、零重叠、零空闲重绘与性能审计
```

---

## 4. 性能预算与当前实测

### 4.1 已验证达标与实测项

| 指标 | 目标 | 当前实测 | 状态 |
| --- | --- | --- | --- |
| 10 MiB 单键增量 reparse（`pica-markdown`） | < 1 ms | **0.50 ms** | 达标 |
| 10 MiB 文档 8 次编辑（reparse + 投影拼接） | — | **0.36 ms 合计** | 达标 |
| 4 万字文档桌面增量打字（`pica-ui` 无头帧） | ≤ 8.33 ms (120fps) | **< 4 ms** | 达标 |
| 4 万字文档虚拟滚动布局节点数（`perf_tests`） | < 2,500 节点 | **~962 节点**（8 号 GPU 场景） | 达标 |
| 侧栏/大纲拖拽重调宽（`Live<f32>`） | 0 次 `view()` 重建 | **0 次重建** | 达标 |
| 静止帧重绘（`pica-visual-check.py` 8 场景） | 0 帧空闲绘制 | **8/8 场景 `the window draws none`** | 达标 |
| 10 MiB 无头核心关闭文档并 `malloc_trim` 后常驻 | 不泄漏、可回落 | RssAnon 155.8 → **2.8 MiB**（四轮不涨） | 达标 |

### 4.2 尚未达标项与真实数据（由 `#419` 持续跟踪）

| 指标 | 目标 | 当前实测与成因 | 跟踪 Issue |
| --- | --- | --- | --- |
| Green CST 内存密度 | ≤ 4.0 B/char | **7.718 B/source-byte**（10 MiB 语料 80.9 MB；500 表格 22.78；50 层嵌套 72.55）。根因在于每顶层块固定成本（根 `SumTree` 24.1 MB + 节点头 21.9 MB + packed block 34.9 MB），其中单换行空行块占顶层块数 44.4%（约 18.7 MB）。 | [#419](https://github.com/shihuaidexianyu/pica/issues/419) |
| 桌面端真实物理内存与 100 万字对标基准 | 常规笔记 ≤ 180 MB；100 万字输入 P50 ≤ 6 ms | MacBook M5 含媒体会话实测物理内存曾达 **478 MB**；缺少 Rune 版 100 万字及真机对比 `quiet-md` 的完整基线，且存在无用 `HeightSumTree`、公式字体按线程重复加载、缺全进程缓存总上限、Mermaid 同步渲染 4 处热点。 | [#419](https://github.com/shihuaidexianyu/pica/issues/419) |
| 极端 2.4 MB 单块连续编辑 | < 16 ms | 已修复 `process_emphasis` 二次遍历（单次编辑 1,791 ms → ~228 ms + 33 ms reparse），桌面层加了 64 KiB 超长单块快速视窗安全阀防卡顿，核心单块增量仍待进一步优化。 | [#419](https://github.com/shihuaidexianyu/pica/issues/419) |

---

## 5. 当前核心与演进缺口总表

所有开放缺口已统一收敛为清晰、可验收的 GitHub Issues：

| 缺口方向 | 核心问题 | 对应 Issue |
| --- | --- | --- |
| **性能与内存** | 对比 `quiet-md` 建基准、压低 CST 到 ≤ 4 B/char、清理无用 `HeightSumTree`、共享公式字体、全进程缓存上限、Mermaid 后台化 | [#419](https://github.com/shihuaidexianyu/pica/issues/419) |
| **CLI 与后台常驻** | 独立 `pica daemon`、Windows IPC 管道、统一 `--dry-run`/`--json`、`pica watch` 与已有标签复用 | [#420](https://github.com/shihuaidexianyu/pica/issues/420) |
| **Rune 深度能力** | `Tracked`/`region` 局部刷新、`prewarm_gpu`/`on_ready`、PDF 可选复制层 `positioned_text`、`rune-highlights`、原生材质/打印/浮窗 | [#421](https://github.com/shihuaidexianyu/pica/issues/421) |
| **插件解耦与生态** | 解耦核心内散落的官方插件分支、让 CLI 感知 `[plugins]`、建立插件指标/后台隔离熔断与三层沙箱协议 | [#422](https://github.com/shihuaidexianyu/pica/issues/422) |
| **自定义语法与排版** | 线性时间自定义行内/块语法、保存前冲突检查器、自定义块盒模型与导出可读降级 | [#423](https://github.com/shihuaidexianyu/pica/issues/423) |
| **名词解释与词库** | 独立本地词库目录、一键收录记笔记、Agent 日报 `pica glossary` 联动 | [#424](https://github.com/shihuaidexianyu/pica/issues/424) |
| **Markdown Artifact 发布** | 设置页自定义 AI 输出提示词模板、`pica prompt` 注入、`pica artifact publish` 发布与修订对比 | [#425](https://github.com/shihuaidexianyu/pica/issues/425) |
