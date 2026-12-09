# Pica 原生 Markdown 编辑器目标架构

> 文档性质：目标架构设计。
> 标准基线：CommonMark 0.31.2，显式分层 GFM 与 Pica 扩展。
> 产品形态：Rust + GPUI 原生轻量 Markdown 笔记工作台（带文件夹工作区与内置 MCP Server），不使用 Electron、Tauri 或 WebView 作为编辑核心。

---

## 1. 设计目标与核心范式

### 1.1 设计目标

Pica 旨在打造轻量、高速、AI 原生的 Markdown 笔记工作台，让一份纯文本 Markdown 文档及所在工作区在**所见即所得写作、源码精修、文件夹浏览与跨文件检索、大文档浏览、语法诊断与一键修复、统一多格式导出，以及通过内置 MCP Server 与 AI Agent 精准协作**中，始终共享**唯一真相、零损耗、零分叉、亚毫秒响应**。

基础编辑之外的能力逐步迁为随 Pica 分发的官方插件。用户通过设置按需启用，迁移进度见 #371。

### 1.2 核心范式：Buffer-First + 增量 CST + 统一投影

Pica 架构确立单一铁律：

> **不可变 `Rope` 文本缓冲是整个系统唯一的持久化与运行时真相。一切结构、样式、隐藏标记、2D 表格、公式/图片卡片、高亮、诊断、大纲和导出，都是 `Rope + 增量 CST` 的纯函数投影。**

- **编辑** = 纯函数命令读取 `(Rope, RedCst, Selection)`，生成原子 `Transaction` 作用于 `Rope`；
- **渲染态 vs 源码态** = 同一份 `DocumentSession` 上的两种 `DisplayMap` 投影策略（`LiveWysiwyg` 与 `RawSource`）；
- **保存** = 通过原子写入将 `Rope` 原样落盘，零重写、零丢字节、最小化 git diff；
- **导出** = 直接遍历同一份 `SyntaxDocument` CST 生成目标格式，保证编辑器与导出共享同一语法语义。

### 1.3 长期设计原则

这些原则用于判断方案和评审变更。具体实现可以演进，改变跨模块契约或长期取舍时用 ADR 记录依据。当前实现范围和验收结果见[能力状态](feature-status.zh-CN.md)。

- **保留文档原貌。** Markdown 文本是唯一的文档事实。Live、Source、索引、诊断、导出和 Agent 工具消费同一份文本及语法事实。正文修改走可验证、可撤销的事务。
- **保障连续写作和低内存。** 输入、IME、光标移动与滚动优先响应。可见区域按需布局和绘制，离屏位置由摘要与高度估算支持，派生布局和媒体缓存受预算约束。性能取舍以实际交互延迟和内存测量为依据，见 §8 和 §13。
- **耗时工作统一进入后台任务。** 全文扫描、批量检查、索引构建与重建，与导出、发布和导入遵守同一生命周期。自动触发和手动触发适用同一规则，见 §3.2。
- **按变更范围增量处理。** 输入、配置和依赖足以验证结果仍有效时，复用已有结果。重新解析、生成、写入或提交的范围限于受影响部分。无法确认复用正确时重新计算。
- **用户掌握有后果的操作。** 发布前提供预览，覆盖已有导出文件前确认目标，Agent 写入遵循已配置的权限和审阅策略。操作界面突出当前目标和下一步，运行时及能力详情集中在设置。
- **基础 Markdown 编辑是产品核心。** 打开本地文档、输入、查找、基础显示、撤销、保存和文件导航由核心提供。插件声明稳定身份和类型化贡献。宿主按 `[plugins]` 配置装配入口和运行时，持有文档会话、提交权限、焦点和任务生命周期。扩展点和迁移进度见[官方插件设计](plugin-system.zh-CN.md#01-最小接入模型)及 #371。

---

## 2. 总体数据流

```text
User Input / Key / Pointer / IME / Widget      External AI Agents (MCP)
        │                                               │
        ▼                                               ▼
Pure Command Layer (pica-editor)           pica-mcp (stdio / Local IPC)
  → atomic Transaction(origin: User)         → atomic Transaction(origin: Agent)
        │                                               │
        └───────────────────────┬───────────────────────┘
                                ▼
┌─────────────────────────────────────────────────────────────┐
│ WorkspaceSession & DocumentRegistry (pica-workspace)        │
│  ├─ 文件夹工作区 / .gitignore 文件树 / 全局搜索 / 双链索引    │
│  └─ DocumentSession (文档级共享真相，CoW 结构共享，支持分屏)  │
│       ├─ Rope + BufferMetadata (UTF-8/UTF-16/Line/CRLF)     │
│       ├─ UndoHistory (O(1) CoW Rope + saved_revision)       │
│       ├─ Incremental Green/Red CST + Slug + ReferenceIndex  │
│       └─ Layered Diagnostics + QuickFix (BufferOffset)      │
└─────────────────────────────────────────────────────────────┘
        │
        ├──────────────────────────────┬────────────────────┐
        ▼                              ▼                    ▼
PaneState (每窗格独立，同步偏移)   Export Pipeline       MCP Resources / CLI
  ├─ SelectionSet / IME 态        CST → Pandoc JSON    实时上下文 / 章节 /
  ├─ DisplayMap (Live/Raw)        AST (stdin) →        表格 / 诊断 / 审阅流
  ├─ FindState / ScrollAnchor     pandoc --from=json
  └─ HeightSumTree / DirtyFlags   → HTML/PDF/DOCX/...
        │
        ▼
BlockLayoutCache (LRU) + Async Sub-Renderers (LaTeX / Mermaid / Image / Tree-sitter)
        │
        ▼
Single GPUI EditorView + EditorCanvasElement (绕过 Taffy 正文直绘)
  ├─ GPU 分批绘制 (背景/选区/字形/SVG/波浪线/光标/滚动条)
  └─ 侧边栏工作区(文件树/搜索/大纲) + Viewport Islands (2D 表格 / Popover / Agent Diff)
```

---

## 3. 状态分层与所有权

为原生支持**文件夹工作区、同文件单实例共享、左右分屏与 MCP 实时协作**，状态严格划分为 **工作区层（`WorkspaceSession`）**、**文档级共享真相（`DocumentSession`）** 与 **窗格级视图状态（`PaneState`）**：

| 状态层 | 所在 Crate | 拥有内容 | 生命周期 | 明确不负责 |
| --- | --- | --- | --- | --- |
| `Rope` / `BufferMetadata` | `pica-buffer` | 唯一文本字节、UTF-8/UTF-16/行号摘要、编码/BOM/默认行尾、Anchor | 文档会话（CoW 版本化） | 语法、布局、GPUI |
| `UndoHistory` | `pica-buffer` | CoW `Rope` 版本指针、选区、`saved_revision`、合并时间戳 | 文档会话 | 操控 UI 实体 |
| `SyntaxTree` | `pica-markdown` | Green/Red CST、Heading Slug、`ReferenceIndex`、`reference_epoch`、Outline | 随 `Rope` 增量更新 | 修改文本、操作 GPUI |
| `DiagnosticSet` | `pica-markdown` | 块内/文档级结构诊断、语义诊断与结构化 `QuickFix` | 按 `GreenNode` / `reference_epoch` / 换行上下文缓存 | 篡改标准 CST、访问文件系统 |
| `DocumentSession` | `pica-editor` | `Rope` + `SyntaxTree` + `UndoHistory` + `DiagnosticSet` + 文件监视态 | 单个打开的文档 | 选区、滚动、绘制 |
| `PaneState` | `pica-editor` | `SelectionSet`、`ProjectionPolicy`、`FindState`、`HeightSumTree`、`ScrollAnchor` | 单个编辑窗格 | 持有第二份文档文本；投影快照（`ViewportProjection`）由 `pica-ui` 的 `EditorView` 持有 |
| `WorkspaceSession` | `pica-workspace` | `DocumentRegistry`、文件树、全局跨文件搜索、双链与 Frontmatter 索引、子语言/资源诊断适配 | 工作区生命周期 | 文本排版与绘制 |
| `AnalysisSnapshot` | `pica-workspace` | 不可变 `Rope` / `SyntaxTree` 克隆、revision、资源路径 | 单次后台分析 | 把 LaTeX/Mermaid/资源 I/O 放到 UI 前台 |
| `McpServer` | `pica-mcp` | MCP Resources/Tools、乐观锁校验、路径沙箱、待审 Agent 提案、待前台排空的 range-only `AgentChange` | stdio / 本地 IPC 会话；活动元数据仅到下一次前台广播 | 绕过 `Transaction` 改写、从 revision 猜来源、保存 replacement 副本 |
| `ViewportState` | `pica-ui` | `DirtyFlags`、`BlockLayoutCache`、`VisibleFrameSnapshot`、展开/Popover 态 | 视图瞬态 | dirty 文档、进入 Undo |
| `EditorView` | `pica-ui` | 单 `FocusHandle`、单 `EntityInputHandler`、`EditorCanvasElement`、按 `DocumentSession::track` 映射的瞬时 Agent 高亮 | 窗格窗口生命周期；高亮另有超时/断连清理 | 自行猜测 Markdown 语义、伪造持续 Agent presence |
| `ExportJob` / `ExportRequest` | `pica-export` | CST → Pandoc JSON AST → `pandoc --from=json` 统一导出管线 | 单次导出任务 | 反向修改编辑器状态 |
| `FeishuMarkdownCli` / `SyncPlan` / `SyncStore` | `pica-lark` | 飞书原生 `.md` CLI 适配、可验证远端快照、Base/Local/Remote 计划、私有 Base 与恢复记录 | 显式同步任务与持续链接 | 新 ExportFormat、实时自动上传、绕过 Transaction 改写、MCP 自动同步 |

### 3.1 持久状态、多窗格同步与瞬态严格分离

等待关闭确认的操作绑定工作区模型和窗格身份。对话完成后重新查找目标窗格和标签，再执行保存或关闭。窗格排序和工作区替换期间，原确认只适用于原目标。

Desktop 在一个 GPUI 进程内持有全部工作台窗口。规范化后完全相同的根目录必须复用同一个 `WorkspaceModel`，由该模型继续唯一持有 `McpServer`、`WorkspaceSession` 与 `DocumentRegistry`；不同窗口只复制窗格、标签和呈现状态。规范根目录互不包含的工作区可以并存，但任何打开工作区的路径若与另一存活窗口的根形成祖先/后代关系，或与另一根目录别名指向同一目录身份，必须在替换、恢复或 IPC 打开产生第二份会话之前拒绝。单独一个窗口替换自己的根不受其它窗口规则影响，相同根的新窗口始终安全。当前不共享跨根的原始 `DocumentRegistry`，也不建立跨根文档绑定。

辅助窗口启用崩溃恢复、文件事件轮询和窗口位置记录。独立根使用自己的按根 `SessionState` 恢复；附加到已有根的辅助窗口虽然保留会话目录配置，但其会话写入必须暂停，避免多个视图竞争同一个按根文件。当前不实现关闭主窗口后的同根会话写入所有权转移，也不承诺恢复整个应用的多窗口布局；辅助窗口之后切换到独立根时才重新启用自己的会话恢复。

- 只有提交到 `DocumentSession` 的 `Transaction`（可携带 `TransactionOrigin::User | Agent`）才能改变文档内容并压入 Undo 栈。
- **精确脏态追踪**：`DocumentSession` 维护 `saved_revision: u64`，与当前 `Rope` 版本号直接比对决定 `dirty`——用户输入后撤销回已保存版本时，`dirty` 与窗口未保存指示自动清零。
- **多窗格偏移同步**：当某一窗格或 MCP Agent 向 `DocumentSession` 提交 `Transaction` 时，其 `Vec<TextEdit>` 会广播给挂载在该文档上的所有其他 `PaneState`，自动修正其余窗格的 `SelectionSet` 与 `ScrollAnchor`（Anchor Adjustment），确保分屏或多窗下光标永不越界或落入 UTF-8 字符中间。
- 光标移动触发的定界符显露、诊断摘要展开/折叠、浮动链接/图片 Popover 开关、HTML `<details>` 展开、查找面板高亮、视口滚动与高度实测更新都属于窗格瞬态：**只置位对应 `DirtyFlags` 并刷新受影响区域，绝不产生 `Transaction`，绝不 dirty 文档，绝不污染 Undo**。
- Live MCP 的真实提交另产生 range-only `AgentChange`，其 `ModelEvent::AgentActivity` 与普通 `DocumentChanged` 失效事件分工明确。Agent 高亮是每个 `EditorView` 独立拥有的瞬态装饰，以 `DocumentSession::track` 锚点随后续事务映射；新增、到期与断连清理只置 `DECORATIONS`，不重建 `DisplayMap`、不触发 `LAYOUT`，也不进入 Rope/Undo。没有持续 Agent 光标或逐 token 写入协议。

### 3.2 后台任务生命周期

**耗时、应在界面主线程之外执行的工作，必须用统一的后台任务接口管理。** 这包括全文扫描、批量检查、索引构建和重建，也包括文档导出、网站导出、发布和导入。自动触发、定时触发和用户主动提交的工作都遵循此规则。同一目标下的文件、分片和批次作为任务步骤上报。

- **工作区管理任务。** 内存注册表记录每项任务所属的工作区或文档。共享后台执行器运行任务，界面接收进度和结果。结果依赖特定文档版本时，应用前核对目标和 `Revision`。
- **每项任务只记录一次终态。** 任务从排队进入执行，在需要确认时保留同一任务 ID。阶段代际（`generation`）用于拒绝过期事件。收到取消请求后进入取消中，由执行端确认停止后记录结果。历史有固定上限。工作区关闭时取消仍可取消的任务并释放回调。
- **执行端报告实际进度。** 有实际计数时显示已处理量，例如已检查的文件、已生成的页面或已复制的字节。总量未知时显示阶段。进度缓冲只保留最新样本。
- **任务结果从右下角查看。** 点击任务图标展开活动任务和近期结果。任务行显示名称、阶段、结果及相关操作，失败详情按需展开。导出表单负责格式、目标和覆盖确认，提交后关闭表单仍可继续导出。运行时组件、版本和重新检查放在设置。持续存在的问题由通知中心呈现。
- **进度更新只刷新任务界面。** 完成结果按各功能的失效规则更新受影响的状态。正文布局、`DisplayMap` 和撤销层各自响应所属的输入变更。

文档与网站导出、发布、导入、Git 读写、全文搜索、检查、批量安全修复、反向链接索引、大文件加载及草稿扫描通过工作区任务注册表报告。多个窗口打开同一工作区时共享任务记录。实时编辑和视口按需加载由所属编辑器或查看器管理。

目录遍历、文件读取和检查在执行端定期检查取消状态。批量修复在工作线程重算每个文件的安全编辑，回到主线程核验版本和来源，再逐文件提交。取消保留已提交的文件。可中断的 Git、飞书和转换子进程使用原有的取消令牌。一旦进入单次解析、原子提交或已发出的 HTTP 请求，任务等这一段退出后再确认结果。Live MCP 导出和审阅后的转换在工作线程生成暂存产物。发布前核对当前授权、审阅哈希、文档版本和目标指纹，转换取消时保留待审阅提案。推送已确认时，仍可停止后续的 Pages 配置，并保留继续配置的入口。

---

## 4. 文本缓冲、事务与 O(1) CoW 撤销

### 4.1 `Rope`（多维摘要 `SumTree`）与 `BufferMetadata`

底层文本采用 Copy-on-Write B-tree `Rope`，每个内部节点摘要保存：

- `len_utf8: usize`（UTF-8 字节长度）；
- `len_utf16: usize`（UTF-16 code unit 长度，服务 macOS/Windows IME）；
- `lines: usize`（换行数，完整区分并保留 LF 与 CRLF）；
- `first_line_len` / `last_line_len` / `max_line_len`。

`BufferMetadata` 记录打开文件时探测到的元信息：

- **编码与 BOM**：默认 UTF-8，探测并记录是否含 UTF-8 BOM；遇到非法 UTF-8 字节序列时以明确错误或只读提示拦截，绝不静默丢字；
- **原生行尾风格**：探测文件主行尾（`Lf` / `Crlf`），结构化命令据此插入新行。需要规范化全部换行的场景共用 `LineEnding::normalize`，按输入文本将 CRLF、LF 和单独 CR 转为调用方选择的行尾；
- **边界步进**：内部存储使用 UTF-8 字节边界，用户级光标步进与选词严格遵循 **UAX #29 Extended Grapheme Cluster**（完整保护复合 Emoji、变音组合字符、CJK 与藏文等复杂脚本）及中英文混排词边界。

核心复杂度保证：

- 插入、删除、切片、行号↔字节互转、UTF-8↔UTF-16 互转全部 **`O(log N)`**；
- 克隆任意历史版本是 **`O(1)` 的 `Arc` 指针复制**。

### 4.2 `Transaction` 与纯函数命令层

一切内容修改统一表示为原子 `Transaction`：

```rust
pub struct TextEdit {
    pub range: Range<BufferOffset>,
    pub replacement: String,
}

pub struct Transaction {
    pub edits: Vec<TextEdit>,        // 按 BufferOffset 升序、互不相交
    pub selection: SelectionSet,     // 事务完成后的新选区（BufferOffset）
    pub undo_policy: UndoPolicy,     // Coalesce | Boundary | Ignore
}
```

所有结构化编辑（打字、回车续写列表/引用/Callout、退格剥离标记、`Tab`/`Shift-Tab` 缩进、加粗/斜体快捷键、表格增删行列、批量替换、粘贴规范化、诊断一键修复）均为纯函数：

```text
command(&DocumentSession, &PaneState, Args) -> Option<Transaction>
```

完全不依赖 GPUI，可在纯 Rust 内存中以毫秒级运行数千个单元测试与随机模糊测试（Property Fuzzing）。

### 4.3 O(1) 结构共享撤销与重做

- `UndoHistory` 保存 `(Rope, SelectionSet, timestamp, group_id)`，利用 `Rope` 的 CoW 结构共享，保留 1,000 步历史仅占用增量字节内存。
- Undo / Redo 只需将当前 `Rope` 切换至目标版本，增量更新 CST 与受影响的视口缓存：**零实体销毁重建，零聚焦丢失**。

---

## 5. 统一增量语法前端

详细设计见 [Markdown 统一增量语法前端技术设计](markdown-frontend.zh-CN.md)。架构级核心约束如下：

1. **Span-based 无损词法**：连续普通文本合并为单个 Span Token，叶子长度之和精确等于 `Rope` 长度，内存开销压至 ~2–4 B/char。
2. **Open-Container Stack 增量块解析**：严格实现 CommonMark Appendix A 容器栈，并集成 GFM 与 Pica 块级扩展（含文档首行 YAML/TOML Frontmatter）；采用不可变相对长度 `GreenNode`（`Arc` 共享），编辑时仅重算受影响的顶层块并在干净同步点复用其余全部子树。文档根 children 与顶层块元数据以持久 `SumTree` 保存，增量 splice 为 `O(log N + M)`，不在每次按键时重建全量数组。
3. **文档级 `ReferenceIndex` + 懒加载行内 CST**：块级解析同步提取引用/脚注定义并维护 `reference_epoch`；段落/标题/表格单元格的行内 CST 按 Green 身份与精确引用快照懒计算，使用 byte-weighted LRU 加一个会被新超大值替换的 oversized 槽位缓存，打开 10 MB 文件只解析视口内可见块。

   编辑投影、诊断、HTML 与 Pandoc 都通过 `pica_markdown::cst::footnote_id` 从 CST 读取脚注 ID。HTML、Pandoc 和导出的 Mermaid 发现共用 `fenced_code_language`，按渲染规则解码围栏的 info string，再取首词。
4. **原生无损覆盖**：CST 完整表达所有标准与扩展节点及其开闭定界符；嵌套强调、任意起始序号的有序列表、嵌套子块、行内图片、引用内标题等合法 CommonMark 结构均可直接呈现与编辑。

---

## 6. 坐标系与 `DisplayMap` 统一投影

### 6.1 全系统仅保留两套核心坐标

| 坐标类型 | 类型封装 | 含义 | 消费者 |
| --- | --- | --- | --- |
| `BufferOffset` | `struct BufferOffset(usize)` | `Rope` 中的 UTF-8 字节偏移 | `Transaction`、选区、光标、CST、诊断、Undo、大纲、查找、LSP |
| `DisplayPoint` / `DisplayOffset` | `struct DisplayOffset(usize)` | 经 `DisplayMap` 折叠/替换/软折行后的视觉坐标 | 文本排版、命中测试、光标与选区绘制 |

- **强类型隔离**：禁止裸 `usize` 跨层裸传；`BufferOffset` 与 `DisplayOffset` 在类型系统层面不可混用。
- **UTF-16 边界封装**：仅在 GPUI `EntityInputHandler` 入口/出口通过 `Rope` 的 `O(log N)` UTF-16 摘要即时转换，核心层永不出现 UTF-16。
- **映射结构**：`DisplayMap` 内部使用分段线性 `SumTree` 仅记录折叠/替换区间的长度差，双向映射复杂度 **`O(log K)`**（`K` 为折叠/替换区间数），内存与时间开销仅与折叠区间数相关。
- **两套投影 API**（2026-12-01 `b233bcc` 起，详见 [Markdown 前端 §5.3](markdown-frontend.zh-CN.md)）：`ViewportProjection` 是按需的，只为 `FoldSource::fold_at` / `folds_in` 查询到的顶层块解析折叠与行内内容；`DisplayMap::build` 是急切的，对每个顶层块投影。**生产路径只用 `ViewportProjection`**（正文、大纲、文件夹预览），`DisplayMap` 没有生产调用方，只作为测试、基准与内存基线的参照实现——`ViewportProjection` 的单元测试用它校验逐偏移等价。下文凡称“投影”者，在生产路径上指 `ViewportProjection`。
- **增量 splice**：`SyntaxTree::changed_blocks_since` 由 reparse 谱系给出被替换的顶层块区间（多次 reparse 可组合），`DisplayMap::build(previous)` 与 `ViewportProjection::new(previous)` 都据此对旧状态做持久 splice，仅重算被替换块以及新旧 reveal 触及的块，其余块（候选与折叠列表 `Arc`）原样共享，单键开销与文档块数无关；引用定义变化时逐块比较成功/失败 label 查找形成的精确快照，只重算依赖值变化的块；无依赖块继续共享，策略切换或谱系过旧才回退为全量重建。增量结果必须与全量重建在所有坐标映射、折叠与 bias 上等价（`tests/display_map_incremental.rs` 属性测试）。

### 6.2 多视图模式统一为 `ProjectionPolicy`

- **`ProjectionPolicy::LiveWysiwyg`**：折叠非聚焦节点的语法定界符与容器前缀，将表格/公式/Mermaid/独立图片/Frontmatter 投影为 Block/Inline Widget。
- **`ProjectionPolicy::RawSource`**：零折叠（`BufferOffset == DisplayOffset`），全量显示原始 Markdown 字节 + CST 语法着色 + 行号槽 + 精确诊断波浪线。`present_block` 的每个 `Run` 除 `RunStyle` 外还携带由同一 Green/Red CST 派生的 `TokenClass`：标题、容器/列表标记、强调/代码/数学定界符、代码、数学、链接文字与目标、Frontmatter、表格及 HTML 均有独立语义角色；Source 仅据此查语义色，不做正则预处理，也不改变 run tiling、UTF-8/CRLF 坐标或 IME 映射。
- **0ms 切换与原生分屏**：切换渲染/源码模式只需替换 `PaneState` 的 `ProjectionPolicy` 与 `EditorView` 持有的投影快照（`ViewportProjection`），**零重解析、零重建状态、选区与滚动位置按 `BufferOffset` 精确锚定**；同一份 `DocumentSession` 可同时挂载左右双 `PaneState` 实现原生实时分屏。

---

## 7. WYSIWYG 交互、输入法与剪贴板契约

Buffer-First 架构下，通过 **“视觉块盒模型 + 光标响应投影 + 轻量化 Island + 纯函数结构命令”** 提供流畅的所见即所得编辑体验：

### 7.1 块级容器呈现与结构化命令

- Live 布局区分实际的空白行和只有容器标记的行（#320）。普通空白行和容器标记行都使用正常正文行高。绘制、光标、选区与点击命中使用同一份实际行高，离屏估算采用相同规则。标题前只有真正的空白行参与留白补足。
- 开启任务列表语法时，列表项行首的 `[ ]`、`[x]` 与 `[X]` 可以以行尾或文件尾结束（#321）。空任务仍生成复选框语法节点，可点击切换，在末尾按 Enter 按空项规则退出或反缩进。
- 标题（`# `）、引用（`> `）、Callout（`> [!NOTE]`）、无序/有序/任务列表（`- `、`1. `、`- [x] `）、脚注定义（`[^id]: `）的行首标记由 `DisplayMap` 折叠，视觉块携带对应布局盒模型（字号、左缩进、引用竖条、Callout 卡片框、列表符号/复选框）；文档首行 Frontmatter（`---`/`+++`）以紧凑元数据卡片呈现。CalloutHeader 将 `[!TYPE]`、可选 `+`/`-` 与自定义标题保留为独立源范围：Live 默认折叠类型标记并呈现语义标题/图标，标题获焦时揭示原标记；卡片 tint 与左边条按 CST 容器源范围跨 leaf 连续绘制，内部空行不产生条纹，自定义标题及行内公式仍走统一 inline CST 管线，Source 模式不做折叠。
- **Frontmatter Metadata Island**：只有合法、闭合且解析为映射的 YAML/TOML Frontmatter 才在 Live 中显示结构化卡片；Canvas 为整个原子块预留与 Island 共用的高度，命中、光标和选区仍映射到原始 `BufferOffset` 范围，不维护第二份元数据文本。卡片直接切换标准 `draft` 字段；无 Frontmatter 时同一命令可创建最小 YAML 块。`frontmatter_set_draft` 通过一次共享 `Transaction` 保留正文、注释、其他字段格式与 CRLF/LF，所有 Pane 同步且只需一次 Undo；无法安全保留式编辑的布局和歧义重复键拒绝修改。Source 模式始终显示原始文件头，malformed/unclosed Frontmatter 回退为源码并保留诊断；合法但 `draft` 含义不明确时仍显示元数据，只禁用开关。卡片中的网站提示只描述 Frontmatter 的作用，最终可见性仍由 `.pica-site.toml` 的文件/文件夹规则共同决定。
- `pica-markdown::frontmatter` 从 CST 读取闭合的 Frontmatter，并解析为统一的元数据映射。编辑器、工作区索引和导出共享读取规则。编辑器负责源码改写和事务，导出负责生成 Pandoc `Meta`。
- 软折行发生在视觉块内容宽度内，天然对齐缩进边界。
- 键盘结构命令（纯函数 `Command → Transaction`）：
  - `Enter`：按当前 CST 祖先栈自动续写列表项/引用/Callout 前缀，空列表项则自动反缩进或退出容器；
  - `Backspace`：在视觉行首剥离容器前缀（例如把列表项/标题降级为段落），或自然合并到上一块；
  - `Tab` / `Shift-Tab`：整体缩进或反缩进当前列表项（或跨多行选区）。缩进候选使用增量 CST 检查新层级，同时核对受影响块的列表项数量。若子项被解释成普通文本，整次缩进保留原文和选区。桌面在选区未触及列表项时输入制表符，表格导航仍优先。见 #344；
  - 复选框点击：直接提交 1 字节 `Transaction`（`[ ] ↔ [x]`）；
  - **尊重局部风格**：命令检查 CST 原始 token，保留原有列表符号（`-`/`*`/`+`）、强调符号（`*`/`_`）与行尾风格（LF/CRLF）。

### 7.2 行内语法展开与防排版抖动策略

- **短定界符（`**`、`*`、`` ` ``、`~~`、`^`、`~`）**：光标离开节点时折叠定界符、呈现富文本样式；光标触碰或进入节点范围时原地柔和显露定界符；光标位于闭合标记内侧（`**bold|**`）与外侧（`**bold**|`）天然对应不同 `BufferOffset`。
- **长元数据（链接 URL、图片路径/属性、脚注 ID）**：聚焦时**不把超长 URL 直接塞回段落正文引发整段折行剧烈抖动**，而是在该 CST 节点处弹出锚定的**轻量化浮动 Popover**，直接编辑 `Rope` 中对应 URL/Title/Alt 的精确 `BufferOffset` 区间。
- **格式化快捷键（`Cmd+B` / `Cmd+I` / `Cmd+E` / `Cmd+K`）**：纯命令检查选区是否被对应 CST 节点包裹，执行原子包裹或剥离定界符的 `Transaction`。

### 7.3 富媒体、2D 表格与语义 HTML Islands

- **2D Pipe Table Island**：
  - `DisplayMap` 将整张 `Table` CST 节点的 `Range<BufferOffset>` 投影为一个视口内挂载的 2D 表格视图；
  - 每个单元格直接绑定其 CST `TableCell` 的 `Range<BufferOffset>`，**不维护独立的 `TableData` 副本**；
  - 表格列切分严格遵循 GFM §4.10（块级按未转义 `|` 切分单元格，并将单元格内的 `\|`（含行内代码中）解转义为字面 `|` 后再做行内解析）；用户在 2D 表格视图中键入字面 `|` 时，由命令层自动在 `Rope` 中写入 `\|`，粘贴多行文本自动转为 `<br>`；
  - 列数不齐的表格（伴随 `VMD104` 警告）按最大列数安全补齐视觉占位格，绝不崩溃或截断数据；显示与 `Tab` 导航使用 `TableView::display_column_count`（最宽一行），而 `TableOp` 只寻址 `TableView::column_count`（表头单元格数，GFM §4.10），因此任何编辑操作都不会在表头写出分隔行没有的列而破坏表格；
  - 当光标位于 `Table` CST 节点内时，`TableNavPolicy` 接管 `Tab`/`Shift+Tab`/`Up`/`Down` 按单元格与列对齐导航；跨表格内外的框选自动退化为线性 `BufferOffset` 范围高亮，复制与删除精确作用于 `Rope`；增删/对齐行列通过纯函数 `table_rewrite(&Rope, &RedCst, op) -> Transaction` 完成。
  - Live 的「表格操作」入口与当前网格对齐。打开菜单后选中当前表格，以活动单元格为参照提供明确的行、列和对齐操作。鼠标和键盘使用同一套网格坐标预览插入边线、删除范围和对齐列。预览只更新浮层。确认时才对同一文档版本和单元格提交一次可撤销的改写。
  - `pica-markdown::cst::table_delimiters` 从表格分隔行读出各列的对齐和连字符数。编辑器用它保留分隔行的源码宽度，HTML 和 Pandoc 用同一个 `ColumnAlignment` 生成各自的格式。
  - 表格、公式和 Mermaid 的源码显露范围统一排除块末尾的 LF 或 CRLF。表格检查选区端点是否位于范围内，公式和 Mermaid 检查选区是否与范围接触或相交。
  - 公式和 Mermaid 的内存渲染共用请求去重、有界缓存与取消后释放待处理项的流程。各渲染器提供自己的缓存键和预算，本地媒体按文件指纹管理结果的有效期。
- **块级公式（`$$...$$`）与 Mermaid**：未聚焦时渲染缓存的原生 SVG（`ratex-svg` / `mermaid-rs-renderer`）；聚焦时以“源码编辑区 + 实时预览”形态展开，直接编辑 `Rope` 中对应源码区间。Mermaid 复用导出管线的纯 Rust 子语言渲染器，不引入 WebView、JS 运行时或外部命令；缓存键包含源码、主题 epoch 与设备缩放，解析/布局/SVG 光栅化在后台线程执行并有截止时间、源码/SVG/像素上限。超时、语法错误或资源超限均保留代码块源码并显示错误提示，不 panic、不在绘制线程重试；完成时只失效等待该键的块，经 `DirtyFlags` 与测量高度回写执行 ScrollAnchor 补偿。画布最终只绘制静态位图，图表中的链接或脚本没有交互/执行能力。
- **内联原子盒（`$x^2$`、内联图片、脚注角标）**：向 GPUI `shape_text` 提供精确测量宽高的内联占位 run，在 `paint` 阶段按 `position_for_index` 精确定位绘制缓存 SVG/纹理/角标；跨原子盒框选与复制直接提取原始 `Rope` 文本（如 `$x^2$`）。长度不同的原子替换（包括公式占位串长于 `$...$` 源码）没有内部显示坐标，源码区间内部与终点必须映射到整个占位串的终点，禁止按源码字节数走进替换文本；图片最后覆盖透明、无墨迹且不可在内部折行的占位 run。
- **独立本地图片（V0.1 增量实现）**：一个段落只含一个 `Image` CST 节点时，`pica-ui` 可将其投影为图片块；目的地按当前文档的 `WorkspacePath` 做纯词法归一化，后台读取前再次 canonicalize 并确认仍位于工作区内。首版仅加载工作区内相对路径，不自动请求 HTTP(S)、`data:` 或 `pica:` 资源；加载失败或遇到不支持的目标时保留原 Markdown 投影及 alt 文本。内联图片仍保留为后续增量。
- **语义 HTML 白名单**：`<details>/<summary>`、`<kbd>`、`<u>`、`<sup>`/`<sub>`、`<br>`、白名单 CSS `<span style>`、`<img>`、`<table>` 在 `LiveWysiwyg` 中原生渲染（`<details>` 展开态属于 `ViewportState`，不 dirty 文档）；`<script>`、`<iframe>`、`on*` 事件属性与 `javascript:` URL 强制拦截并以安全源码形式展示，同时发射 `VMD204`。

### 7.4 IME 组合输入与跨折叠光标导航状态机

- **IME 预编辑态冻结契约**：
  - 当系统输入法处于组合态（`marked_range.is_some()`）时，**严禁触发自动配对、行首 Markdown 快捷转换或定界符折叠**，避免拼音/候选词被提前拦截破坏；
  - 预编辑过程中的中间字符替换不拆分独立 Undo 步，仅在 `commit` 上屏时将最终变更作为一个原子 Undo 事务入栈；
  - `EntityInputHandler::bounds_for_range` 直接查询最近一帧 `VisibleFrameSnapshot`，将 `marked_range` 经 `BufferOffset → DisplayPoint → Window Pixels` 精确回传，保证 macOS/Windows 候选框在普通段落、缩进容器与表格单元格内均紧贴光标。
- **光标穿越折叠区间的确定性状态机**：
  - 左右移动按 UAX #29 Grapheme Cluster 步进；当光标从外部触碰折叠定界符节点时，立即展开该节点定界符并推进到相邻真实字符边界，绝不出现“按方向键光标停滞原地”的死锁；
  - 上下移动维护 `goal_x: Pixels` 跨越软折行与块边界；遇到不可内联落点的 Block Widget（图片/分割线/公式预览）时支持整块选中或自然越过；进出表格时按 `goal_x` 映射到对应水平列。

### 7.5 双格式剪贴板与异步资源管线（`AssetStore`）

> **待验证扩展**：由 Pica 全局管理内容寻址资源、在正文中使用 `pica://asset` 或可选公网 HTTPS 镜像，并在 Git 发布与 Pandoc 导出阶段规范化资源链接的候选方案，见 [Pica 托管资源、统一链接与优雅降级设计提案](managed-assets.zh-CN.md)。该提案尚未验收；在接受前不改变本节既有资源目录、图床配置或任何核心架构不变量。

- **Copy / Cut**：
  - 同时向系统剪贴板写入 `text/plain`（精确 `Rope` Markdown 切片，跨块/跨表/跨公式无损保真）与 `text/html`（由同一 `pica-markdown` CST 切片渲染，方便无缝粘贴至外部富文本应用）；
  - GPUI 0.3.14 的桌面 `ClipboardItem` 不提供 HTML 传输，因此 `pica-ui` 在生产平台通过 `clipboard-rs` 写原生双格式，确定性 GPUI 测试才使用私有 metadata 携带 HTML；原生富格式写入失败时仍写入精确 Markdown 纯文本并向用户报告降级，绝不丢失复制内容；
  - 选区仅落在单个格式化节点内部子串时复制对应子串，覆盖完整节点或跨块时复制完整 Markdown 源码。
- **Paste 智能路由**：
  - 位于 fenced/indented code、code span、math、inline/block HTML 或 `RawSource` 模式时，一律按独立纯文本表示原样写入，不做富文本转换；IME 预编辑期间不执行结构粘贴；
  - 选中文本状态下粘贴合法 URL 时，通过单次 `Transaction` 自动包裹为 `[selected](url)`；
  - 网页 HTML 先由 `pica-editor::html_paste` 用 `html5ever` DOM 做有界清洗与语义转换（输入 4 MiB、输出 8 MiB、深度 128），脚本、样式、事件属性、嵌入活动内容及不安全 URL 被丢弃；产出的 Markdown 仍由唯一 `pica-markdown` CST 解析，HTML 解析器不是第二个 Markdown parser，也不使用正则预处理。转换失败或不适用时回退到未修改的纯文本，并显示错误；
  - 粘贴剪贴板位图、拖入本地图片文件或通过 Edit → Insert Image 选择文件时，统一进入后台异步 **`AssetStore` 管线**（图片、音频、视频；见 #102）。多文件引用合并后只调用一次 `commands::paste_at`；完成提交捕获原选区与 `Revision`，并以 `expected_revision` 拒绝覆盖等待期间的后续编辑，全文插入始终是一笔 Undo。Undo 只撤销正文引用，不删除可能已经共享的资源文件。
- **本地 `AssetStore`（`pica-workspace`）**：
  - `[files] asset_directory` 是工作区相对目录，默认 `assets`，支持 CJK/空格但拒绝绝对路径、反斜杠、控制字符及空/`.`/`..` 分量；目录和最终文件必须同时通过 canonical 沙箱与文件树 hidden/`.gitignore` 规则，创建父目录后、原子写入前再次检查真实路径；
  - 导入与编辑器预览共用 `pica-media::decode_raster`，接受 PNG、JPEG、GIF、WebP、BMP。宽高各不超过 8192，解码分配上限 128 MiB，像素数上限 32 × 1024²。导入的编码文件上限为 64 MiB，预览为 32 MiB。导入在完整解码成功后原样存储文件，预览由 UI 转换像素后绘制；
  - 导入与便携导出用 `pica_media::MediaKind::max_copy_bytes` 取得按内容类别划分的复制预算。便携导出的未知资源和单文件导出的临时副本采用图片预算；
  - 文件名采用内容 SHA-256 的前 128 bit 与真实格式扩展名，相同字节重复导入直接复用且不改写，短哈希指向不同字节则报告冲突。写入复用工作区原子写；正文使用相对当前文档、百分号编码的普通 Markdown 目的地，不引入 `pica://` 或第二份文本真相；
  - 文件/目录重命名沿用 `rename_with_references` 的 CST `Destination` 精确更新。删除资源不自动重写正文；缺失目标由相同 revision 的后台资源分析产生 `VMD203`，可在 Problems 面板查看。远程 URL 抓取、图床上传和托管资源提案仍不属于当前实现。

---

## 8. 布局、直绘管线与高效重绘

### 8.1 单一 `EditorView` 与 `EditorCanvasElement` 直绘

每个编辑窗格仅由 **1 个 `EditorView` GPUI Entity** 承载，拥有 **1 个 `FocusHandle`** 与 **1 个 `EntityInputHandler`**：

- Taffy Flexbox **仅负责外围窗口壳**（标题栏、侧边栏、状态栏、查找栏、对话框、菜单、浮动 Popover）；外围控件统一经 `pica_ui::components` 门面使用 gpui-component（[ADR 0001](adr/0001-ui-component-layer.zh-CN.md)），组件库的富文本/Markdown 视图、语法高亮与多行/代码编辑输入禁止使用，外围单行输入框各自持有焦点，不改变本节单 `FocusHandle` / 单 `EntityInputHandler` 契约；
- **整个文档正文视口是一个单一自定义 `gpui::Element`（`EditorCanvasElement`）**，彻底绕过文档正文的 Taffy 节点树开销：
  1. **`request_layout`（`O(1)`）**：仅向 Taffy 申请 1 个 `size_full()` 区域；
  2. **`prepaint`（仅处理视口）**：查 `HeightSumTree` 定位可见 + overdraw 区间 `[first..last]`（约 20–50 项），从 `BlockLayoutCache` 取出或计算 `Arc<BlockLayout>`，回填实测高度并执行锚点补偿，产出不可变 `VisibleFrameSnapshot`（含选中区 quad、IME 下划线、光标 quad 与命中几何）；
  3. **`paint`（按 GPU 合批顺序绘制）**：在 `window.with_content_mask(viewport)` 内按图元类型分批提交以最小化 draw call 切换：
     1. 块背景、Callout 卡片、代码块底色、引用竖条、表格网格线（`paint_quad`）；
     2. 选区高亮与查找命中高亮（`paint_quad`）；
     3. 缓存的 `WrappedLine::paint` 字形 + 内联/块级 SVG 与图片纹理；
     4. 诊断波浪线与 IME 组合下划线；
     5. 光标与自定义滚动条浮层。
- 跨块拖选、`Cmd+A`、跨块剪切/粘贴、跨块 IME 与多光标均在单实体内原生完成。视口内活跃对象的控件按需挂载。

**文档对象与它的控件共用布局。** 表格、图片、播放器及语法扩展生成的块对象，从同一帧布局取得外边界和对象局部锚点。对象及随附的按钮、工具栏和命中区域共用从块到画布的坐标变换与视口裁剪。滚动只改变整组的位置。选区决定激活哪个对象以及操作的行列或局部范围。绘制可以按图元和交互顺序分批提交，位置始终由对象布局提供。

表格的绘制、点击判断和操作入口共用网格边界。入口固定在表格的上沿外侧，选择不同单元格只更新操作目标。菜单可以拥有自己的焦点和键盘作用域，其展开位置从入口取得，必要时按可用空间翻转或缩短。入口滚出视口后，关联菜单随之关闭。长表的边角离屏时，显式右键或键盘操作可以用可见单元格作为上下文锚点。内嵌播放器的绘制、控制和命中也从同一个播放器矩形推导。

### 8.2 分级脏标记（`DirtyFlags`）与零开销热路径

所有 UI 变更必须先归类到最小脏位，严格隔离重绘开销：

```rust
bitflags! {
    pub struct DirtyFlags: u32 {
        const CARET_ONLY   = 1 << 0; // 光标闪烁：复用上帧快照，仅改光标 alpha，0 shape / 0 分配
        const OVERLAY_ONLY = 1 << 1; // Hover 链接、滚动条淡入淡出、诊断提示：0 shape
        const SELECTION    = 1 << 2; // 光标/选区变化：重算选区 quad + 触碰节点的局部 reveal
        const SCROLL       = 1 << 3; // 滚动：复用视口内缓存，仅 shape 新滚入边缘的 1~3 项
        const LOCAL_EDIT   = 1 << 4; // 单块编辑：仅失效受影响 1 个 GreenNode + 1 次 SumTree 更新
        const WIDTH_RESIZE = 1 << 5; // 栏宽变化：仅立即重排可见块，离屏块标 Stale 懒重估
        const THEME_COLOR  = 1 << 6; // 仅配色变化：刷新 TextRun 色板，不动 HeightSumTree
        const THEME_METRIC = 1 << 7; // 字体/字号/行高/DPI 变化：清空 BlockLayoutCache 并重估高度
    }
}
```

- **光标闪烁（2Hz）**：走 `CARET_ONLY`，直接复用 `VisibleFrameSnapshot`，单帧耗时 **< 0.1 ms**；
- **鼠标移动 / Hover**：在 `VisibleFrameSnapshot` 上二分定位块 + `WrappedLine::closest_index_for_position`，仅在命中的交互目标变化时才触发 `OVERLAY_ONLY` 重绘；
- **Agent 活动装饰**：新增/过期/断连清理走实际实现的 `DECORATIONS`（等价于目标伪码的 overlay-only 类别），只根据现有可见块重算高亮矩形；0 次 DisplayMap 重建、0 次正文 shape、0 次整篇重排。文本事务本身的 `LAYOUT` 失效独立存在，不能借闪烁提示放大其开销；
- **单键输入**：走 `LOCAL_EDIT`，只重新 shape 1 个发生变化的 `GreenNode` 并更新 `HeightSumTree` 1 个叶子（`O(log N)`），屏幕上其余 ~30 块 100% 命中缓存。

### 8.3 `HeightSumTree` 与视口锚点补偿（Scroll Anchoring）

为解决变高虚拟列表在滚动和异步加载时的跳屏问题，采用两级高度 + 锚点补偿：

1. **两级高度与 `O(log N)` `HeightSumTree`**：
   - 渲染态以顶层视觉块为节点，源码态以逻辑行/行块为节点；每节点记录 `(height_px, state: Estimated | Measured | Stale, width_epoch)`；
   - 未进视口项采用极廉价的宽度感知高度估算（基于 `content_width` 与块类型边距，**绝不调用 `shape_text`**）；进视口布局后回填精确 `Measured` 高度；
   - `scroll_y → 首个可见项` 与文档总高查询均为 **`O(log N)`**；
   - 宽度切换只在树上记录当前 `width_epoch`，`get` / `iter` 读取时把不匹配的旧 `Measured` 派生为 `Stale`，不重写整棵树；显式 `Stale` / `Estimated` 状态保持不变，新测量仍通过 `splice` 以 `O(log N)` 回填。
   - 高度进入树时在 `Pixels` 边界量化为 **1/256 logical px** 的非负整数定点单位；`HeightSummary`、`YDim`、总高与块顶边只做整数累加，严格满足 `SumTree` 的结合律与分组无关契约。单棵树总高上限为 **2^52 logical px**。`try_from_blocks` / `try_splice` / `try_set_measured` 原子拒绝负数、NaN、Infinity 与总高溢出，失败不修改原树；既有便捷入口对同样的程序员几何错误 panic，合法输入行为不变。`ScrollAnchor` 仅在输入/输出边界转回 `Pixels`，不得重新用浮点累计内部高度。
2. **锚点补偿（`ScrollAnchor`）**：
   - 维护当前阅读锚点 `ScrollAnchor { buffer_offset, viewport_offset_y }`（视口顶部第一条可见内容距视口顶边的像素偏移）；
   - 当任何位于锚点**上方**的项因首次实测、异步图片/公式到达或宽度变化产生高度差 `Δh` 时，同步修正 `scroll_y += Δh`，确保用户视线聚焦行在屏幕上的像素位置**纹丝不动**。

3. **超大顶层块的分组窗口布局**：顶层块不小于 64 KiB 且叶子数超过 128 时（如 5 万项列表），`BlockLayout` 不再整块 shape。叶子按每 64 个切成稳定**分组**，仅视口 ±1 组与选区端点所在组经 `present_block_selected`（只为选中叶子计算内联样式）和同一个 `layout_block` 真实 shape；其余叶子是只占位、无 rows 的占位叶子，高度取估算值，shape 过的分组则记住**实测外延**（`LazyHeights`，按块 key 与块序号保存，编辑后实测值沿用）。分组与块共用同一 `LayoutKey`、`BlockLayoutCache` 与 `HeightSumTree`，不引入第二布局真相。位于视口顶部之上的分组由估算变为实测产生的高度差作为 `drift` 回报，`layout_pass` 将其并入 `ScrollAnchor.viewport_offset_y`，使屏幕内容不跳动；竖向光标移动等需要整块行信息的路径（`block_layout`）仍整块布局。单个叶子（巨型段落、超大围栏、大表格）尚不能在叶子内部分窗。

### 8.4 窗口缩放、超长单行防护与异步子渲染

- **窗口缩放（Resize）视口优先策略**：
  - 正文栏宽变化时仅将全局 `width_epoch += 1`（`O(1)`），不遍历全文档；`HeightSumTree::mark_stale_except` 同样只记录 epoch，旧测量在读取时派生为 `Stale`；
  - 当前帧只对视口内的 ~20–50 项按新宽度重新 `shape_text` 并通过 `ScrollAnchor` 锁死当前阅读行，保证拖拽窗口 120fps 跟手；
  - 离屏项在滚入视口时（或空闲帧时间片内按批）根据最新 `width_epoch` 惰性重估高度。
- **超长单行硬防护（Anti-Stall Guard）**：
  - 渲染态下，超长 URL / `data:image/...;base64,...` 由 `DisplayMap` 折叠为短占位符，绝不送入 `shape_text`；
  - 源码态与代码块中，超过单行安全阈值（如 4,096 字节）的超长逻辑行自动切分为固定字节宽度的 **Visual Wrap Chunks** 分片虚拟化排版，并对超长行自动跳过 Tree-sitter 语法高亮，防止压缩 JSON / base64 行拖死帧率。
- **重型子渲染全异步（Stale-While-Revalidate）与安全边界**：
  - `ratex-svg`（LaTeX）、`mermaid-rs-renderer`、本地/远程图片解码与代码块 Tree-sitter 高亮**严禁同步运行在 `prepaint`/`paint` 线程**，全部交由后台线程池（`cx.background_executor()`）异步计算并写入有界缓存；
  - **Tree-sitter 高亮解耦与熔断**：`pica-ui` 的默认 `syntax-highlighting` feature 当前内置 Rust、JavaScript/JSX、Python、JSON grammar，别名先归一为固定 language ID；其他语言及 `--no-default-features` 保持等宽源码。布局仅从同一 CST 的 `CodeBody` 与非 `SYNTAX` code runs 提取代码，显式保存代码字节到原始 `BufferOffset` 的分段映射，因此引用/列表容器前缀不会进入子解析器。每个工作线程通过 `thread_local` 复用 `Highlighter`/`Parser`，后台任务由 50ms executor deadline 与原子取消标记共同约束；Tree-sitter 在 parse-progress/query 迭代中响应取消，超时路径等待 worker 退出后才发布失败。文档 revision 变化取消旧任务，请求 ID 阻止过期完成覆盖新任务；有界 single-flight 缓存按 `(content_hash, language_id, content_len)` 仅存代码局部字节范围与语义 `CodeScope`，不存颜色或源码。Scope 到达只淘汰等待它的块布局，主题/Live/Source 切换复用同一 scope 缓存；单行超过 4,096 字节或代码体超过 256 KiB 时不提交解析。绘制时查 `SyntaxTheme`，切换暗/亮主题零重算高亮；未编译对应语言 grammar 时优雅降级为等宽纯文本（`--no-default-features` 始终可编译）；
  - **网络图片安全与缓存（`ImagePipeline`）**：对相同 URL 做在途请求去重，强制下载体积上限、解码最大像素尺寸上限（防解压炸弹）与内网/本地地址防护（防 SSRF），维护有界内存/磁盘 LRU 缓存；默认加载 `https://` 并在配置中提供“仅点击加载远程图片”隐私选项；Pandoc 导出时复用已缓存的本地图片资产实现离线可导出。**当前实现仅完成本地独立图片管线**：有界字节读取、解码宽高/内存限制、单飞去重与按解码字节数及完成条目数双重约束的内存 LRU（在途条目不淘汰）；远程 URL 的默认加载、隐私开关与磁盘缓存仍未实现。
  - 加载期间优先沿用上一版本缓存纹理/尺寸，首次加载采用图片头元数据或固定宽高比占位；完成后通知窗格局部失效并配合 `ScrollAnchor` 无跳变替换。当前本地图片首载使用固定高度占位；旧纹理保留与文件变更自动刷新仍待实现。

### 8.5 `BlockLayoutCache`、主题双分层与多屏 DPI 适配

```rust
pub struct BlockLayoutKey {
    pub green_node_ptr: usize,            // GreenNode Arc 地址，内容未变则恒定
    pub reference_epoch: u64,             // 引用/脚注表变化才失效含引用块
    pub document_path: Arc<str>,          // 文档重命名后重新解析相对媒体路径
    pub content_width_px: u32,            // 量化后的正文栏宽（0.5px 步进）
    pub scale_factor_bits: u32,           // 显示器 HiDPI scale factor
    pub theme_metric_rev: u64,            // 字体/字号/行高/间距版本
    pub theme_color_rev: u64,             // 配色板版本
    pub reveal_range: Option<(u32, u32)>, // 当前块内被光标展开的局部区间
    pub mode: ProjectionPolicy,           // LiveWysiwyg | RawSource
}
```

- **主题严格拆分为两层**：
  - **`ColorPalette`**：纯颜色与边框色调；切换暗/亮色主题且字号不变时仅递增 `theme_color_rev`（触发 `THEME_COLOR`，不动 `HeightSumTree`）；
  - **信息文字与装饰分离**：`readable_muted` 只表达仍需阅读的辅助文字，`decorative_faint` 只表达 hairline、引用条、表格线等无独立信息的装饰，禁止用装饰色冒充正文、placeholder、tooltip、搜索详情、设置说明或 disabled 标签。浅色与深色主题的普通尺寸信息文字（含 secondary text）在 paper / raised / sunken 以及 normal / hover / selected / disabled / notice / zebra 的实际 source-over 合成表面上均须达到 WCAG 2.x 4.5:1；测试必须按 sRGB 线性化后的相对亮度计算，不得以 HSL lightness、放大字号或加粗替代。组件库默认的半透明 disabled 文字由 `pica_ui::components` facade 覆盖为全不透明可读 token，交互禁用状态仍由背景、光标和事件处理表达；主文字、accent 与诊断色板须有防漂移回归测试；
  - **图标 glyph 与点击热区分层**：`ShellTheme` 以 logical px 分离 `inline_icon_size` / `inline_hit_target`（14 / 24）、`toolbar_icon_size` / `toolbar_hit_target`（18 / 32）与 `activity_icon_size` / `activity_hit_target`（20 / 36）；普通操作热区不得小于 32×32，compact 只用于保持 24px 文件树行、状态栏和小型 Island 等明确密度约束，Activity bar 保持 44px 宽。`pica_ui::components::icon_button` 默认使用 toolbar 层级，调用方只能经 facade 选择 inline 或 Activity 层级；facade 独立设置依赖库的 glyph 尺寸和外部 target，禁止只放大 SVG 而保留小热区。图标按钮必须有 tooltip、可访问名称、原生 Tab / Enter 行为和可见焦点环，disabled 与 loading 均保持相同热区且不响应操作。测试须在 1× / 1.25× / 2× scale factor、组件 rem 缩放、深浅色、中英文、长标签与窄窗口下测量逻辑热区、相邻间距、24px 行高和真实离屏像素；
  - **`TypographyMetrics`**：字体栈（西文正文 + CJK + 复杂脚本 + Emoji + 等宽代码回退链）、字号、行高、段距、块内 leaf 间距、字距与栏宽约束；变更时递增 `theme_metric_rev`（触发 `THEME_METRIC`），清空旧布局并按各窗格自己的 `ScrollAnchor` 重估高度，不合并或重置窗格选区。
- **字距进入统一 shaping 结果**：设置中的正文字号（10–32 logical px）、行高倍率（1.2–2.2）、段距与块内 leaf 间距（0–32 logical px）、字距（0–4 logical px）经版本化设置校验并持久化。GPUI 0.2 没有直接的字距参数时，必须在字体回退、复杂脚本 shaping 与 Emoji 处理之后，按 UAX #29 grapheme 边界调整公开 glyph advance，并由调整后的同一 `WrappedLine` 重算软折行；绘制、选区、caret、IME 与 hit-test 全部消费这一份布局，禁止插入伪造空格或只偏移绘制。行内公式在共享原子占位盒内额外预留 `math_inline_padding_x` 的两侧水平间距，公式图片保持原尺寸与 baseline 并居中；块级与行内公式的缓存键包含最终字号，排版变更后异步重渲染并走既有 `ScrollAnchor` 补偿；表格、Source 与图片布局复用相同排版 token 和高度管线。
- **多显示器 DPI 迁移**：窗口跨 Retina / 普通屏拖动导致 `scale_factor` 变化时，自动命中不同 `scale_factor_bits` 键，确保字形栅格与 SVG 清晰度即时刷新。
- **2D 表格局部重排**：每个 `Table` 块的 `BlockLayout` 缓存列宽分配与各单元格 `WrappedLine`；编辑单个单元格仅重算该单元格及其所在行最大行高，无需整表重排。

---

## 9. 分层诊断、QuickFix 与未闭合防级联契约

已打开文档的诊断继续随 revision 更新。桌面工作区的全库诊断在 Problems 页面可见时扫描并按变更更新；隐藏时取消排队或正在执行的扫描。活动栏在该页隐藏时展示当前文档的诊断数，避免打开工作区就读入全部未打开文档。MCP 显式发起的诊断仍按其请求运行。

诊断系统彻底与标准语义解析解耦：**诊断是建立在不可变无损 CST 与 `ReferenceIndex` 之上的纯分析通道，永远锚定真实的 `Range<BufferOffset>`，绝不对剥离后的可见显示文本做猜测性重解析。**

### 9.1 三层诊断模型

1. **结构与定界符层（块内同步、按 `GreenNode` 缓存）**：
   - `VMD001`（Error）：未闭合代码围栏；
   - `VMD002`（Error）：未闭合块级公式 `$$`；
   - `VMD003`（Warning）：严格诊断下 suspicious unmatched inline-code run；只读取 resolved inline CST 中未被 Code Span 匹配的 `BacktickRun`；
   - `VMD004`（Warning）：严格诊断下 suspicious unmatched inline-math run；排除转义、已匹配结构，以及 `$` 后直接跟 ASCII 数字的常见货币正文，避免 `$100` 等误报；
   - `VMD005`（Error）：文档首行未闭合 Frontmatter（`---` / `+++`）。
2. **文档级语义层（依赖 `ReferenceIndex`，仅在 `reference_epoch` 变更时重算）**：
   - `VMD101`：悬空链接/图片引用定义（`[text][missing]`）；
   - `VMD102`：未定义或未使用的脚注（`[^id]`）；
   - `VMD103`：重复定义的引用/脚注 ID；
   - `VMD104`：Pipe Table 行列数不对齐。
3. **嵌入式子语言与资源层（宿主适配，统一后台快照）**：
   - `VMD201`：LaTeX 公式语法错误（`pica-workspace` 调用 `ratex-parser`，经 UTF-8 边界映射到 `BufferOffset`）；
   - `VMD202`：Mermaid 语法错误（`pica-workspace` 调用独立子语言 parser，将结构化行列映射到块内真实位置）；
   - `VMD203`：本地相对路径图片/文件断链（剥离 query/fragment、百分号解码、词法规范化与 symlink 沙箱检查）；
   - `VMD204`：不安全 HTML 标签/属性被安全过滤提示。

   `VMD201`–`VMD203` 不在 `pica-markdown` 内执行子语言解析或 I/O。UI 只捕获不可变 `AnalysisSnapshot`，在后台完成行内提取、子语言解析和资源检查，并仅向相同 `revision` 回写；CLI/MCP 同步消费同一快照。`VMD003`/`VMD004` 提供只插入一个反斜杠的 `EscapeInlineDelimiter` QuickFix；任意 LaTeX/Mermaid 错误或资源缺失没有可靠通用修复，不得伪造自动改写。
4. **共享风格 lint 层（默认只诊断）**：`VML001` 非 hard-break 行尾空白、`VML002` 相邻无序列表混用 marker、`VML003` 超过上限的连续空行。规则只读取现有 CST，由工作区根目录 `.pica-lint.toml` 配置 off/warn/error 和少量参数；UI、CLI 与 MCP 消费同一结果。详细边界见 [Markdown linter ADR](markdown-lint.zh-CN.md)。

所有核心诊断输出 **`DiagnosticCode` + 结构化参数**（附默认英文描述），由 `pica-ui` / `pica-cli` 按当前 i18n 语言包格式化展示，核心层不硬编码自然语言文案。

### 9.2 缓存身份、坐标重定位与换行上下文

结构诊断块缓存以 **`Arc<GreenNode>` 身份 + `reference_epoch` + 文档首个换行风格（None/LF/CRLF/CR）** 为键，采用保守 heap-byte 权重的 LRU；entry 保留 `Arc` 并做指针一致性校验，不能只信任可能被复用的裸地址。文档级重复定义与未使用脚注仍按 epoch 失效，不错用行内局部快照。未触及块移动后，命中项必须同步 rebase 诊断 span、owning block、QuickFix 的全部 `TextEdit` 与文档事实，每次命中最多 clone 一次更新后的分析结果。首个换行符由 Green 汇总定位，再通过 `TextSource::slice` 读取，保证 CRLF 跨 Rope chunk 仍正确。

同一不可变文档根另保留一条完整诊断结果，避免大文档顺序扫描时有界块缓存循环淘汰。缓存只改变计算路径，不得改变增量与全量诊断的任何字段。

后台诊断从已有 CST 排除无需解析行内语法的段落。单行行内节点没有尾部空白时无法产生行尾空白诊断，跨行或可能包含行尾空白时继续按已解析语法区分普通空白、硬换行和字面内容。工作区检查只对含方括号标记的行内节点解析直接链接与图片，只对含美元符或反斜杠标记的行内节点解析公式。围栏、块公式与引用定义沿用块级检查。检查复用已有 CST token，保留原偏移和取消点，不增加常驻缓存。桌面在请求较新的修订时取消仍在执行的旧检查，旧任务退出后直接检查当时最新的修订，同一文档仍只运行一项检查。见 #393。

### 9.3 未闭合围栏/公式块的防级联组合契约（架构强约束）

为同时满足 **“写作零惊吓”** 与 **“语义 100% 统一、绝不篡改标准文法”**，必须同时实施以下两项机制的组合：

1. **输入期：容器感知的自动配对补全（Command Layer）**
   - 当光标位于块首（允许 0–3 空格，自动识别并继承外层 `> ` / 列表缩进前缀），不在已有代码块或公式块内部，且不处于 IME 组合态时，键入 ```` ```[lang] ````、`~~~[lang]` 或 `$$` 后按 `Enter`，通过单次原子 `Transaction` 插入：

     ```text
     \n<container_prefix>\n<container_prefix><closing_fence>
     ```

     并将光标置于中间行内容起点。
   - **防误补护栏**：若同容器下方已存在孤立的匹配闭合围栏（例如用户在已有代码上方补开围栏），则抑制自动补全，避免产生多余围栏。
   - **退格清理**：在刚自动生成的空围栏内直接按 `Backspace` 时，连带清理自动插入的空闭合行。
2. **损坏态 / 手动删掉闭合围栏：严格 CST + 单点非级联诊断 + 多策略 QuickFix**
   - **严格语义不妥协**：Parser 严格按 CommonMark / Pica 规范解析到容器结束或 EOF，确保渲染态、源码态与 HTML/PDF 导出语义完全一致。
   - **严格单点隔离**：CST 节点标记 `missing_close: true`，仅在开定界符的 `BufferOffset` 产生 **1 条** `VMD001` / `VMD002` Error，绝不对后续被吞入的行级联派生二次错误。
   - **多策略结构化 QuickFix（均以标准 `Transaction` 执行，可 `Cmd+Z` 撤销）**：
     1. **在首个合理断点闭合**（主操作）：在紧邻代码内容后的首个空行或疑似新块起点前，补入带同级容器前缀的闭合围栏；
     2. **在容器/文档末尾闭合**（保底操作）：在块尾补入闭合围栏；
     3. **取消围栏 / 转为纯文本**：移除或转义开围栏，立即恢复后文块结构。

### 9.4 三种呈现与对外接口

所有诊断经统一的 `DisplayMap::buffer_range_to_display_range` 投影：

- **未聚焦 WYSIWYG**：按顶层块聚合，仅显示 1 个克制摘要角标（数量 + 最高级别），点击展开详情或跳转到对应位置；未闭合围栏/公式块额外在块头提供主 QuickFix 按钮。
- **聚焦编辑态**：在当前块精确范围画波浪线并提供提示与一键 QuickFix。
- **源码模式**：在原始 `BufferOffset` 精确范围画波浪线，行号槽显示级别指示。
- **语言服务与 AI 生态**：同一套 `Diagnostic` 与 `CodeAction`（`Vec<TextEdit>`）直接序列化为 JSON，无缝对接独立 LSP 进程与 AI CLI。

---

## 10. 查找、替换、大纲与导航

### 10.1 跨模式查找与原子替换（`FindState`）

- **流式搜索**：在 `Rope` 块切片上直接运行普通文本、大小写敏感、整词与正则搜索（零全文 `String` 拷贝）；大文档在后台线程池异步分片执行并按文档版本号回传结果。
- **折叠区间感知**：在 `LiveWysiwyg` 模式下，当当前激活的搜索命中落在被折叠的语法区间内（如链接 URL、强调定界符、公式源码）时，自动局部展开该节点（或唤起对应 Popover）并高亮命中范围。
- **原子批量替换**：`Replace All` 将所有匹配项收口为 **单次原子 `Transaction`**（单批 `Vec<TextEdit>`），支持一次 `Cmd+Z` 完整撤销。

### 10.2 零拷贝大纲（Outline）、链接安全与工作区导航

`pica_workspace::markdown_name_parts` 定义 Markdown 文件名的扩展名识别规则。工作区树和路径分类要求存在主文件名。桌面新建表单用同一规则识别缺少主文件名的输入，再给出对应提示。

Markdown 正文编辑、浏览器 HTML 净化、桌面导航及导出图片策略共用 `pica_markdown::uri_scheme` 识别 URI scheme。公开链接的 `http`、`https`、`mailto` 和 `tel` 名单由 `pica-markdown` 持有。HTML 保留属性规范化和特定 data image 策略，工作区资源诊断、站点旧路径及附件保留各自的兼容规则。

拖入的文件和媒体、引用随改名更新、以及插入页码链接，都用 `WorkspacePath::relative_path_to` 从源文档所在目录计算工作区链接。各入口用相同的路径计算结果和各自的编码策略。

工作区资源链接、桌面导航、MCP 文档 URI 与站点共用 `pica_workspace::uri` 的百分号编解码。接入方保留各自的格式兼容、UTF-8 和 NUL 处理，以及 scheme、路径范围、文件类型、资源可见性检查。写入 Markdown 源码的工作区链接保留 CJK 和 Emoji，面向发布的 URL 按 UTF-8 字节编码。

- **统一 Heading Slug 与文内跳转**：大纲作为 `SyntaxTree` 顶层 `Heading` 的零拷贝视图 `(level, BufferOffset, title_range, slug)`，遵循统一的 Unicode Slug 算法（小写、保留 CJK、空白转 `-`、重名递增 `-1`/`-2`），保证大纲、文内 `#anchor` 与 Pandoc 导出锚点完全一致；点击大纲项、锚点或脚注角标经 `ScrollAnchor` 平滑跳转。
- **大纲行内投影**：标题复用同一 `ViewportProjection` / `present_block` 与 resolved inline CST，保留粗体、代码、链接文本和图片 alt 等可读样式；`InlineMath` 经共享 RaTeX `MathStore` 在后台渲染，pending/失败时显示可读源码。列表保持固定行高并在窄侧栏不换行截断；渲染缓存只保存派生视图数据，点击目标始终取原始 `title_range.start`，主题、字号与设备缩放进入公式缓存键。
- **链接点击安全白名单**：
  - 外部链接强制 **URI Scheme 白名单**（仅允许 `http` / `https` / `mailto` 交由系统打开；拦截或强警示 `file://`、`javascript:`、`smb://` 等危险协议）；悬停链接时在状态栏展示真实目标防钓鱼；
  - 相对路径 `.md` 链接（如 `./other.md#section`）直接在 Pica 工作区内打开并跳转对应锚点。
- **轻量笔记工作台与内置 MCP Server**：文件夹工作区、侧边栏文件树、快速跳转（`Cmd+P`）、全局跨文件搜索（`Cmd+Shift+F`）、双链索引、`DocumentRegistry`、单实例 IPC，以及内置 `pica-mcp` Server（Live-Attached / Headless 双模式、CST 级读写工具、乐观锁与人机审阅流）详见 [工作区与内置 MCP Server（AI-Native）技术设计](mcp-server.zh-CN.md)。

---

## 11. 文件 I/O、安全保存与统一导出

### 11.1 原子保存、外部变更监测与崩溃恢复

- **原子写入（Atomic Save）**：
  - 无论在渲染态还是源码态，保存均**直接输出 `Rope` 的精确字节**，完整保留未编辑区域的换行、空白、标记风格和引用定义位置；
  - 写入流程为：在目标同目录创建临时文件 → 写入全部字节并 `sync_all` → 继承原文件权限并原子 `rename` 覆盖目标（若目标是符号链接则写向其最终目标路径），防止崩溃或断电截断文件。
- **外部文件变更监测（File Watcher）**：
  - `WorkspaceSession` 持有整个工作区的递归 OS-native 监听器；后台回调只向有界通道投递事件，不接触 `DocumentRegistry` 或 GPUI。前台对事件去抖、按路径去重后统一对账并刷新已展开的文件树，窗口无需先失活再激活；关闭或替换工作区时随 session 释放监视线程与订阅。
  - 事件通道、单批处理数和待处理路径数均有上限；监听初始化失败、后端错误或事件风暴会只提示一次并停止实时监听，退化到窗口激活时的对账，绝不在后台无界排队或静默丢失降级状态。
  - 监听已打开文件的外部写入（如 `git pull`、外部脚本或协同工具修改）：
    - 文档干净（`!dirty`）：以一次完整范围 `Transaction` 热重载 `Rope`，保留同一 `DocumentId`、`DocumentSession`、所有窗格和 Undo 历史；既有 edits 广播映射所有选区、marked range、滚动锚点与高度树，随后把当前 revision 标为 `saved_revision`，因此重载后干净而 Undo 到旧正文会重新变脏；
    - 文档有未保存修改（`dirty`）：弹出非阻塞冲突条（“加载磁盘版本 / 保留当前编辑 / 另存为”），绝不静默覆盖用户或磁盘内容。
  - 自身原子保存产生的事件仍按保存后的 fingerprint 对账，相同字节只刷新元数据，不提交重载事务，也不形成自刷新循环。
- **本地崩溃恢复（Crash Recovery）**：
  - 有未保存修改时，按防抖周期将增量/草稿状态异步写入本地应用数据目录；正常保存或主动放弃关闭后清理草稿；异常退出重启时提供一键恢复。
  - 当前实现使用版本化、有大小上限的原子草稿，单独保留 BOM 与精确 `Rope` 正文；启动时只列出当前 canonical workspace 的草稿。恢复只生成一次 dirty、可 Undo 的内存事务，不自动保存或删除原文档；磁盘基址变化或目标已有 dirty 编辑时拒绝恢复。草稿由一个有界单写者线程按序写入，并按文档 generation 丢弃过期任务；保存后的清理携带预先捕获的 `(workspace, WorkspacePath)`，即使旧 `DocumentId` 已关闭也能完成。
- **另存为与显式放弃**：Save As 先原子写入沙箱内的新目标，再把同一 `DocumentSession`（相同 `DocumentId`、窗格、选区和 Undo 历史）重定向过去，绝不删除或改写原文件；“加载磁盘版本”只在用户显式选择后以同一事务重载管线丢弃 dirty 内存，仍返回原 `DocumentId`。
- **对账兜底**：除 OS-native 事件外，活跃窗口保留 1 秒周期对账，窗口重新激活时立即对账；非活跃窗口只处理实时事件，不持续扫描磁盘。同一磁盘版本只需确认一次“保留当前编辑”，再次外部写入会重新产生未确认冲突。

工作区根下的 `.pica-cache/` 用于按需保存可重建的产物。站点 HTML 放在 `.pica-cache/site-html/`，由桌面与 CLI 构建共享，按条目大小和总量清理。工作区清单和变更处理排除这些路径。渲染缓存的可信摘要放在本机应用数据目录，复用前校验实际读取的内容。源文档和发布状态仍由各自的存储层管理。

### 11.2 全格式统一 Pandoc 导出管线

`pica_export::ExportFormat` 定义可转换格式的目录、规范名称、扩展名、Pandoc writer 和命名别名。桌面下拉和 MCP `doc_export` schema 从目录获取格式，桌面各 locale 提供对应的标签。CLI 额外提供不依赖 Pandoc 运行时的 `json` AST 模式，并用契约测试核对其余选项与目录的映射。

所有文档文件导出格式（HTML、PDF、DOCX、EPUB、ODT、RTF、LaTeX、Typst、PPTX 等）全部通过 **单一管线** 完成，彻底消除多套导出渲染器与 Markdown 语法分叉：

```text
pica-markdown CST + ReferenceIndex
        │  (安全 HTML 净化 + Mermaid 预渲染临时资产)
        ▼
Pandoc JSON AST (经 stdin 管道直传，无需临时 .md 文件)
        │
        ▼
pandoc --from=json --to=<target> --resource-path=<doc_dir>:<temp_assets>
```

- **桌面入口与目标绑定**：File 菜单、每个 Markdown pane 的可见 Export 工具栏按钮（18px glyph / 32×32 target，可访问名称为“导出当前文档”）、pane 的“⋯”菜单、Markdown 标签右键菜单、Markdown 文件树右键菜单及全局快捷键都只分发同一个 `ExportDocument`，打开或聚焦同一个 Export Panel，不建立第二套导出器。标签入口先激活其 pane 中被点击的准确标签；文件树入口通过现有 workspace/document 路径打开准确文件（未保存编辑继续使用同一 `DocumentSession`），再分发动作，避免面板的 active-tab 同步改写目标。PDF、Settings 与非 Markdown 文件不显示标签/文件树导出入口或直接按钮；pane“⋯”仍可打开面板并显示既有不可用原因。入口只绑定文档，真正开始导出时才冻结文本、CST 与 revision，运行期间继续编辑不污染任务。
- **快捷键冲突决策**：`Cmd/Ctrl+E` 已用于编辑器行内代码，不能同时作为全局导出键；导出使用无冲突的 `Cmd/Ctrl+Shift+E`，并纳入跨 Editor、PDF、文件树、Quick Open 与 Export Panel 的重复 chord 回归检查。
- **Pandoc 不解析 Markdown**：`pica-export` 直接把 `pica-markdown` 的 CST 序列化为 Pandoc JSON AST，由 `pandoc --from=json` 负责目标格式排版与打包，确保编辑器与所有导出格式 100% 共享同一语义事实。
- **Pica 扩展精确映射**：
  - `Frontmatter`（YAML/TOML）→ Pandoc `Meta` 元数据；
  - `Callout`（`> [!TYPE]`）→ 带 `callout` / `callout-<type>` class 的结构化 `Div`（结合主题导出 CSS / 模板变量呈现）；
  - `MathBlock` / `InlineMath` → 原生 Pandoc `Math DisplayMath` / `InlineMath`；
  - `Mermaid` → `pica-export` 的高层任务准备阶段从同一 CST 提取 fenced `mermaid` 块，由 `mermaid-rs-renderer` 预渲染至任务私有临时资产目录（HTML/EPUB 使用 SVG，DOCX/ODT/RTF/PDF/PPTX 等对 SVG 兼容较弱的格式光栅化为 2× PNG），AST 中生成标准 Pandoc `Image` 节点并通过 `--resource-path` 引用，任务结束自动清理；纯 AST 转换的默认策略仍保留 `CodeBlock`，只有显式准备导出资产时才启用 Image 投影。LaTeX/Typst/Plain/Markdown 等源码产物保留 Mermaid `CodeBlock` 与原始安全相对图片路径，不引用任务结束后即删除的临时资产。渲染失败是结构化导出错误，不静默改成另一套 Markdown 渲染；
  - `HtmlBlock` / `InlineHtml` → 经白名单安全净化后输出 `RawBlock` / `RawInline`，不安全标签与事件属性在进入 AST 前即被剔除；
  - `Table`、`TaskList`、`Footnote`、`CodeBlock`（保留语言 info）无损映射为原生 Pandoc AST 节点。
- **资源与主题边界**：
  - `ImagePolicy::LocalOnly` 是默认值，也是 MCP 唯一可用策略；远程 HTTP(S)、绝对路径、`~`、反斜杠逃逸与重复百分号编码的 `..` 均不得进入 Pandoc AST。交互宿主未来即使提供远程资源选项，也必须另行实现下载体积、像素、DNS/IP 与 SSRF 防线，不能把 `AllowRemote` 当作这些防线的替代品；
  - 高层导出可注入 light/dark `ExportTheme`，生成确定性的本地 HTML CSS（正文、代码、链接、引用、表格、Callout），并为 HTML 请求增加 `--css`；MCP 不提供任意外部 CSS/模板路径，Pandoc 只收到固定参数数组和任务内生成的资源。
- **随包运行时与 PDF**（[ADR 0006](adr/0006-bundled-export-runtime.zh-CN.md)，取代 #109 的路径设置与系统发现）：
  - 只使用随安装包分发、版本与摘要锁定的 Pandoc 与 Typst（`export-runtime/`，仅相对可执行文件解析；无设置、环境变量、`PATH` 或用户目录入口），缺失、损坏或版本不符一律 fail closed，状态为 `Ready` / `Missing` / `Corrupt` / `Incompatible`；
  - PDF 为显式两阶段：随包 Pandoc 由 JSON AST 生成 Typst 源文档（随包模板），再由随包 Typst 以私有暂存根、仅随包字体（`--ignore-system-fonts`）、空 package 目录与死代理编译；Pica 注入的 HTML 主题仍通过 `--css` 与 `--embed-resources --standalone` 完成；
  - 随包字体不含 emoji，PDF 面板对含 emoji 的文档给出警告。
- **进程安全与取消机制**：
  - 两个子进程均使用参数数组（严禁 shell 插值）、`env_clear` 加最小白名单、私有 `HOME`/`XDG_*`/临时目录和空工作目录；
  - `--version` 与摘要校验在后台线程执行并缓存，导出面板与设置不再提供路径选择；
  - 全程在后台工作线程执行，两阶段共享整体超时与用户主动取消（立即终止子进程及其进程组），stderr 转为结构化错误提示。
- **与剪贴板的职责划分**：编辑器内 `Cmd+C` 生成的 `text/html` 剪贴板片段（以及 CommonMark 652/652 规范测试）由 `pica-markdown` 内置的极轻量纯 Rust 语义 HTML 片段序列化器同步产出，不启动外部 `pandoc` 进程。

---

## 12. Cargo Workspace 模块边界与配置体系

为防止 UI 框架渗透回核心层并加速增量编译，项目组织为严格单向 DAG 的 Cargo Workspace：

```text
pica/
├── Cargo.toml                  # Workspace 定义与统一依赖版本管理
├── docs/                       # 架构、前端与 MCP 技术设计
├── crates/
│   ├── pica-buffer             # Rope(SumTree: UTF-8/UTF-16/Line/Anchor), BufferMetadata, Transaction, CoW Undo
│   ├── pica-markdown           # Span Lexer, 增量 Green/Red CST, Heading Slug, ReferenceIndex, Diagnostics & QuickFix
│   ├── pica-editor             # DocumentSession, PaneState, 多窗格同步, Commands, DisplayMap, HeightSumTree, FindState
│   ├── pica-workspace          # DocumentRegistry, 文件夹工作区, .gitignore 文件树, 全局跨文件搜索, 双链与元数据索引
│   ├── pica-export             # CST → Pandoc JSON AST → pandoc 统一多格式导出 + 资源与安全净化
│   ├── pica-git                # 工作区 Git 操作与站点发布计划
│   ├── pica-github             # GitHub 设备登录、凭据存储与 REST
│   ├── pica-lark               # 飞书原生 .md CLI、安全远端快照、三方合并、私有 Base 与 Rope 同步计划（无 GPUI）
│   ├── pica-mcp                # 内置 MCP Server (stdio / 本地 IPC Live-Attached + Headless, 语义工具, 权限与审阅流)
│   ├── pica-ipc                # 有界版本化帧、本机单用户 Single-Instance 传输与次实例打开请求（无 GPUI）
│   ├── pica-settings           # 版本化用户设置、范围校验/迁移、平台配置目录与原子持久化（无 GPUI）
│   ├── pica-pdf                # 有界 PDF 读取、页面几何与后台 CPU 光栅化（无 GPUI；PDF 不进入 Rope）
│   ├── pica-release            # 固定 endpoint、有界 stable release 元数据与 SemVer 更新检查（无 GPUI）
│   ├── pica-media              # 媒体内容探测、播放后端 trait、纯播放逻辑与测试 fake（无 GPUI；ADR 0004）
│   ├── pica-media-avf          # macOS AVFoundation 后端（唯一含平台 FFI/unsafe 的 crate）
│   ├── pica-ui                 # 薄 GPUI 宿主: EditorView, EditorCanvasElement, 侧边栏工作区, Islands, Agent Diff UI, 外围组件门面 components
│   └── pica-cli                # CLI 入口: `pica mcp` / 无头校验 / 导出 / 工作区检索
└── apps/
    └── pica-desktop            # 桌面应用入口: Single-Instance IPC 宿主, 系统菜单, 文件关联, 文件监听与更新器
```

**依赖边界**

- Cargo manifest 定义实际依赖。生产和测试允许边、GPUI 及 Markdown 解析器隔离由 [ADR 0009](adr/0009-workspace-dependency-policy.zh-CN.md) 和 `scripts/check-boundaries.sh` 校验；运行脚本并传入 `--graph` 可查看当前的依赖图。
- `gpui-kit`（及其携带的 gpui-component）只允许出现在 `pica-ui/src/components/` 门面内，富文本/Markdown/HTML 视图、语法高亮与多行/代码编辑输入由 `clippy.toml` 与 `pica-ui/tests/component_boundary.rs` 禁用（[ADR 0001](adr/0001-ui-component-layer.zh-CN.md)）；
- Single-Instance 与 Live-Attached 共用当前用户独占的有版本、有长度上限的本机 IPC；桌面宿主只拥有一个 `WorkspaceSession`，Live MCP 读取其未保存 `Rope`，所有提交仍经 `DocumentSession::commit` 并广播 `ModelEvent::DocumentChanged`，不得在 socket 线程持有第二份可变工作区或直接操作 GPUI Entity；
- 「设置 → 官方插件 → Live MCP」 在同一用户配置中保存 Live 审核策略和凭证摘要。凭证签发、切换角色及吊销作为单独的原子提交，既有窗口的设置草稿继续按字段合并。设置预览不授予任何新权限。界面生成凭证时单独复制一次明文，客户端配置示例仅包含环境变量占位符。
- [Live 多角色审阅协议设计](mcp-reviewer-protocol.zh-CN.md) 将宿主分配的 principal、连接 session 和显示名分别建模。授权复查、一次性审批及文档提交在同一前台入口执行，审批 actor 与文本事务的 Author 归因分开记录。
- 崩溃草稿是工作区外的版本化本地恢复副本，不是第二份运行时文本真相；恢复必须先形成待用户确认的 dirty 编辑，正常保存/明确放弃后清理，绝不在启动时静默覆盖磁盘；
- 工作区问题、Agent 审阅与任务中心位于右下角状态栏。问题和审阅入口常驻，并打开或激活各自已有的工作区标签。问题角标始终来自最近一次完成的工作区扫描，工作区问题页可见时刷新扫描。Agent 审阅显示工作区待审数。Markdown 窗格的「格式化」按钮作用于该窗格，通过同一个 CST 命令提交一次可撤销的事务。已经符合规则时，按钮旁会短暂显示结果。
- 工作台的侧栏以工作区名称作为目录入口。文件和目录页使用同一个位置栏显示工作区、可点击的祖先和当前位置，深层祖先从「更多目录」访问。切换位置复用当前窗口的目录标签，目录的视图、排序、选中项和滚动位置由该标签记录。目录页默认从画廊或列表单击进入当前窗格的临时预览并将焦点交给编辑区，分栏保留单击选择和就地预览。异步打开完成时重新检查目录页的焦点和目标，实际编辑沿用已有的预览保留机制。[Quiet MD 路径栏源码](https://github.com/s1dashu/quiet-md/blob/f5f74eaeba7386309abb45c56f7cbe1137067314/src/app.rs)
- 目录浏览页在后台加载工作区根目录的 `.picaignore`。它支持 Git 风格的 `#` 注释、`*`、`**`、目录规则和 `!` 例外，默认隐藏 `.gitignore` 和 `.picaignore`。未写导入时，目录页沿用工作区的 Git 忽略规则，再应用 `.picaignore`。写入 `@include .gitignore` 后，目录页只使用这次导入的根目录 `.gitignore` 和自己的显示规则。导入规则按指令所在位置参与匹配，随后可以追加本地规则。`@disable` 后接导入文件中的完整规则，例如 `@disable *.pdf` 或 `@disable /资料缓存/`。它会移除该条规则的所有重复项，其他匹配规则继续生效。规则文件在显式导入模式中继续隐藏。侧栏的小眼睛临时显示被导入规则隐藏的内容，`.picaignore` 自己的规则继续生效。读取错误、不可用的导入或找不到的停用规则会在目录页提示。每份配置的读取上限为 64 KiB，每次目录加载只编译一次，画廊、列表、分栏和预览计数共用结果。Git、侧栏文件树、搜索及显式打开的校验使用各自的规则。
- 文件树默认单击预览。每个窗格保留一个临时预览位置，连续选择复用该位置，文件树保留键盘焦点。双击、Enter 和实际编辑可以保留文件，已有标签按路径激活。设置独立保存单击行为和保留打开的位置。临时预览不写入恢复会话，也不加入最近关闭历史。替换候选会取消同窗格过时的大文档载入和资源请求，后台完成必须重新核对窗格身份。
- macOS 的 `Cmd+Q` 在同一窗口内分两次触发，第一次显示两秒的提示，第二次进入应用原有的未保存检查。按键自动重复跳过确认计数。菜单中的「退出 Pica」直接进入同一检查流程。
- 文档位置栏在左侧显示回到来源的入口，在右侧显示当前文档的保存状态。临时预览保留同一窗格中开始预览时的标签，替换预览不覆盖原来路。返回复用原视图，保留选区与滚动锚点。正文搜索和目录浏览只在当前文件仍对应原来的选择时显示返回入口，搜索结果和目录列表保留自己的滚动与选择。保存失败从当前文档原有状态呈现，可重试。磁盘冲突使用已有的比较及保护流程。见 #388。
- 关闭当前标签优先选择同窗格右邻，右侧为空时选择左邻。关闭后台标签保留当前焦点。恢复 Markdown 标签还原窗格、Live/Source 模式、选区和滚动锚点。PDF 恢复所在页和缩放。最后一个编辑视图仍使用已有的未保存保护。
- 阅读工作台以正文为主表面。侧栏使用低对比独立底色，文件树选中项留出边距；标签用有间距的圆角选中态标记当前文档，保留关闭、拖放、键盘和分屏的入口。配色、控件和输入由 Pica 的语义主题与原生组件实现。文件树行高、圆角和滚动条几何参考了 [Quiet MD 源码](https://github.com/s1dashu/quiet-md/tree/f5f74eaeba7386309abb45c56f7cbe1137067314/src)。
- 正文的离散滚轮增量在短时窗内逐帧平滑应用到 `ScrollAnchor`。使用当前视口和高度索引，缓存和可见范围的计算走既有直绘管线。滚轮反向、直接导航和点击会打断尚未应用的位移，滚到边界时停止请求帧。减少动效时滚轮直接移动。正文只消费纵向占优的滑动。精确像素滚动以手势起点作为路由锚点，跟随原生惯性。图片适应窗口时，横向手势在方向与位移明确后切换一张相邻图。捏合以指针为中心缩放，放大后滑动在当前图内平移。图片与 PDF 均保留键盘入口。
- 窗口通知是以 `document + kind` 为身份、带单调 `generation` 和 Info / Warning / Error 级别的持久集合，不是可被任意后台结果覆盖的单个字符串。相同身份的相同内容去重且保留 generation；保存成功只能用操作开始时的 generation 清理同文档同类型通知，过期 generation 不得清除较新的错误，不同文档或类型互不影响。状态栏只显示最新摘要，`Cmd/Ctrl+Shift+N` 或点击摘要可打开同一集合的详情中心并把键盘焦点移入其中，完整路径、换行显示的错误详情、复制、关联文档和逐条关闭不得依赖短暂 Toast；
- `pica-markdown` 不依赖文件系统、网络与渲染器；
- 上下文分层 `Keymap`（`Editor` / `TableCell` / `CodeBlock` / `Popover` / `FindBar` / `WorkspaceTree`）与 `SettingsStore` 均集中管理，主题 Token 与 i18n 文案严禁散落硬编码。快捷键主修饰键按平台区分（macOS 为 `Cmd`，Linux/Windows 为 `Ctrl`，不得把主快捷键绑到 Super/Win），按词移动、行首/行尾、文档首尾与重做等习惯键位分平台定义，菜单和 tooltip 的快捷键标注随平台变化。`pica-settings` 的 `SettingsStore` 使用带版本的 TOML、原子写入平台用户配置目录；`[general]`、`[appearance]`、`[typography]`、`[layout]`、`[editor]`、`[files]`、`[git]`、`[agent]`、`[mcp]`、`[feishu]` 各有独立结构体、默认值和校验，缺失表取默认值，迁移只改写目标分区（v4 将旧根级 `theme` 移入 `[appearance]`，v5 增加全局侧栏宽度与折叠状态，v6 增加用户级 Pandoc 可执行路径，v7 随 #200 移除 `[export]` 与该路径，旧值被丢弃、其余字段保留）。损坏或未来版本配置只回退并报告，加载过程不得改写原文件。布局保存只更新 `[layout]`，不得重安装主题、失效正文缓存或覆盖设置页的其他未保存草稿；编辑器分屏比例只属于当前 `Open` 会话，新增或关闭窗格后重新平分。`pica-ui` 持有同一已提交设置实体；每个窗口设置面板各自维护 `base`（最近已提交快照）与独立 `draft`，收到外部提交时按字段三方合并：本地未修改字段跟随提交，同字段冲突保留本地值并显示“另一窗口已修改”警告，不得静默 `load` 覆盖。`committed` 是唯一持久化真相，`applied` 是 committed 或唯一 preview owner 的已校验预览；即时预览先整体校验再应用运行期主题/排版并刷新所有窗口，但不写文件，最新 Preview 转移 owner，Save 显式提交并替换 applied，Cancel/reload 只取消自己的 preview，不回滚其他窗口的未提交工作。只有 `SettingsManager::save` 或专用的单项分区保存方法能整体校验、原子持久化并广播保存事件；保存失败不得替换已提交值，单项/全部恢复默认也不得绕过该流程。设置以编辑器区域中的普通标签页打开，与文档标签并排、可切换和关闭，不再是编辑器旁的独立侧面板（未打开文件夹时占据整个窗口主体）；排版样例使用临时工作区中的真实 `EditorView`，与打开文档共用 CST、`DisplayMap` 和 Canvas 管线。
- **封闭产品 `ActionRegistry`**：菜单、直接图标、右键菜单、默认/用户键位及命令面板必须消费同一份编译期产品动作元数据（稳定 ID、双语标题、可访问名称、facade 图标、目标/revision 策略、surface 能力与不可用原因），最终分发现有 GPUI action，不接受任意 shell 或工作区注入命令。目标型入口使用准确 `DocumentId + Revision` 或待解析的 workspace Markdown 路径；后台 Export 仍在开始任务时冻结 revision。全局与深层 context 的 chord 冲突、重复 ID 和重复默认键位必须机械检查。#137 已迁移 `document.export`，#138 已登记 Insert Media、Settings、Source/Live 和面板打开命令并移除其旧默认键位；其他 Editor/PDF/Quick Open/Media 动作暂留兼容表，#139 的用户改键（`keybindings.toml`，即时生效）已基于该 registry 实装；后续动作必须按 [ADR 0005](adr/0005-action-registry.zh-CN.md) 复用并渐进迁移，而不是另建命令源。非 macOS 的每个 `WindowRoot` 通过 `pica-ui/src/components/` 内的 Root 插件渲染组件库 `AppMenuBar`，直接消费同一 GPUI 菜单数据；Recents 与语言切换必须同步刷新所有窗口菜单，菜单关闭后恢复打开前的焦点，不得在业务视图另写一套菜单项或 action 分发。
- **文件 Quick Open 与命令面板分离**：`Cmd/Ctrl+P` 只打开工作区文件 Quick Open，`Cmd/Ctrl+Shift+P` 只打开 ActionRegistry 命令面板，两者不得共享列表或伪装数据源。命令行显示 descriptor 的标题、icon、可访问名称、当前默认键位、enabled 和不可用原因；最近命令按稳定 action ID 排序，模糊匹配针对当前 locale 标题。执行前恢复原焦点并重新 resolve 当前目标，文档身份改变则拒绝执行，旧 revision 不能成为执行授权；禁用行对 Enter 和鼠标均惰性。取消、执行与 focus loss 的焦点恢复语义一致，IME marked range 内 Enter/Escape 不得确认命令或关闭面板。

---

## 13. 性能预算、可观测性与安全

### 13.1 性能目标与压测基线

| 指标 | 目标 | 架构保障 |
| --- | --- | --- |
| 打开 10 MB / 10 万行 Markdown | < 100 ms 首屏可交互 | 增量块扫描 + 懒加载行内 CST + `HeightSumTree` 估算 |
| 大文档单次按键延迟（渲染/源码） | < 1 ms 核心更新 | `O(log N)` `Rope` 编辑 + 局部块重解析 + `LOCAL_EDIT` 单块失效 |
| 渲染/源码模式切换 | < 5 ms（0 重解析） | 仅切换 `PaneState` 的 `ProjectionPolicy` |
| 滚动、拖窗缩放与光标闪烁 | 稳定 120 fps（光标帧 < 0.1 ms） | `EditorCanvasElement` 直绘 + `DirtyFlags` + `BlockLayoutCache` + `ScrollAnchor` |
| 超长单行（如 100 KB base64/JSON） | 帧率不跌落 | 渲染态折叠占位 + 源码/代码块 Visual Wrap Chunks 分片 + 跳过超长行高亮 |
| 内存占用 | Token/CST ≤ 4 B/char | Span-based Lexer + `GreenNode` 结构共享 |

固定 Buffer/Markdown 基准已经落地。2026-11-25 的本机复测中，10 MiB 单键增量 reparse 为 898.07 µs，达到 `<1 ms`；但富 Markdown retained Green CST 为 22.223 B/source-byte，**内存预算未达到**，不得以缩小统计口径记为通过。完整环境、统计范围和其他语料见 [M1 诊断与性能验收记录](m1-acceptance.zh-CN.md)。

> **2026-12-07 更正**：22.223 是 2026-11-25 验收当时的历史值。2026-12-01 的 `b28065d` / `1f33298` 把 Green 的 token / block 存储改为紧凑无损记录后，同一语料、同一统计入口的当前值为 **7.718 B/source-byte**（500 张表格 22.784，50 层嵌套 72.552，高密度 CJK/Emoji 7.908）。数值下降来自表示变化，不是统计口径放宽；**判定不变，预算仍未达到**（目标是 `≤ 4 B/char`，且 `B/char` 与 `B/source-byte` 在 CJK 文本中不能混同）。当前值、复测命令与缺口跟踪见 [Pica 核心契约](core-contract.zh-CN.md) §5.2、§5.3 与 G-3。

M4 已建立 GPUI test host 上的 100k 行 Live/Source/双 Pane 固定验收：本次模式往返、双向滚动、混合分屏、resize 和 caret-only prepare 均通过各自预算；但打开命令为 680.570 ms、打开加首帧为 845.564 ms，**首屏 `<100 ms` 仍未达到**。该语料不是 10 MiB，块内也只完成可见行 paint 虚拟化，尚未完成全部离屏行 lazy shaping。命令、统计边界与逐项结果见 [M4 多 Pane 与直绘工作台验收记录](m4-acceptance.zh-CN.md)。

**可观测性与防回归基线**

- 当前性能验收使用固定 `cargo bench` 语料、开发者 Canvas 计数器与独立的内存基线脚本，量化结果见各里程碑验收记录。
- 桌面持久通知负责向用户报告保存、磁盘冲突、恢复和文件监听错误。崩溃恢复使用编辑期间保存的草稿，具体契约见 §11.1。
- 零外发的可开关本地 tracing 和崩溃诊断日志是设计目标。落盘内容、保留期限及用户控制由后续设计决定。

### 13.2 安全与隐私

- 正文不安全 HTML 默认做白名单语义净化，绝不执行任意正文脚本；外部链接强制 URI Scheme 白名单。
- 远程图片执行请求去重、下载体积与解码像素尺寸双上限（防解压炸弹）及内网 SSRF 防护。
- 外部进程（随包 Pandoc 与 Typst）严格使用参数数组，严禁 shell 字符串插值。
- MCP Server 严格执行工作区路径沙箱、本机单用户 IPC / `stdio` 传输与 `expected_revision` 乐观锁。
- 私有本地文档与个人配置不得未经明确授权发送至外部服务。

---

## 14. 实施里程碑与最终验收标准

### 14.1 自底向上里程碑

1. **M1 — `pica-buffer` + `pica-markdown`**：完成 `Rope`、`BufferMetadata`、`Transaction`、CoW Undo、Span Lexer、Open-Container Stack 增量 Green/Red CST（CommonMark 0.31.2 + GFM + Pica + Frontmatter）、Heading Slug、`ReferenceIndex` 与三层诊断/QuickFix。
2. **M2 — `pica-editor` + `pica-workspace` 无头内核**：完成 `DocumentSession`、`PaneState`、多窗格偏移同步与 `saved_revision`、`DisplayMap`、`HeightSumTree`、`ScrollAnchor`、`FindState`、结构化编辑命令、`DocumentRegistry`、文件夹工作区（`.gitignore` 文件树、全局跨文件搜索、双链与元数据索引）及合成压测基准。
3. **M3 — `pica-export` + `pica-mcp`（Headless 就绪）**：完成 CST → Pandoc JSON AST 全格式统一导出与安全净化；完成 `pica-mcp` 标准 MCP Resources/Tools、工作区沙箱、`expected_revision` 乐观锁与 Headless 模式验收。
4. **M4 — `pica-ui` 直绘 GPUI 宿主与工作台**：跑通 `EditorView` + `EditorCanvasElement` 直绘、`DirtyFlags`、`BlockLayoutCache`、双向虚拟化、超长单行防护、IME 候选框定位、跨块选区、0ms 模式切换与分屏、侧边栏文件树/全局搜索/大纲、诊断三态与 QuickFix 交互。
5. **M5 — Islands、Live MCP 协同与产品化**：接入 Single-Instance IPC 与 Live-Attached MCP（含 Agent 变更审阅流 `review_required` / `auto_apply`）、2D 表格 Island、异步公式/Mermaid/安全图片管线与浮动 Popover、双格式剪贴板与 `AssetStore`、原子保存/外部监听/崩溃恢复、双层主题、i18n、打包与更新。

### 14.2 最终验收矩阵

- **语法与增量正确性**：CommonMark 0.31.2 官方 652/652 全绿；GFM/Pica/Frontmatter 独立正反向测试全绿；任意随机编辑 Fuzz 证明 **增量 CST 与全量重解析 100% 同构**；任意输入通过 CST 叶子拼接精确还原原始字节。
- **无损、I/O 与坐标**：原子保存精确保留未编辑区域原始字节（含 CRLF/BOM）；撤销回已保存点精确清零 `dirty`；外部变更热重载与脏冲突提示可靠；中文/Emoji/组合字符下 `BufferOffset ↔ DisplayPoint ↔ UTF-16`、IME 预编辑冻结、多窗格选区同步、双格式剪贴板与 Undo/Redo 零偏差。
- **布局与重绘**：10 万行文档在渲染态、源码态与分屏态均 120fps 流畅滚动、无跳屏（`ScrollAnchor` 生效）、拖窗跟手、光标闪烁零 shaping、超长单行与畸形代码块不卡顿。
- **诊断与防级联**：自动配对在嵌套引用/列表中行为准确且带防误补护栏；损坏态严格按规范解析、单点报错不级联、三种 QuickFix 均可执行并可撤销；合法文本零误报。
- **工作区、MCP 与统一导出**：单实例同文件共享 `DocumentSession`；全局搜索、文件树与双链索引准确；MCP Live-Attached 与 Headless 双模式通过乐观锁、路径沙箱与审阅流验收；所有导出格式经同一 CST → Pandoc JSON AST 管线生成，语义一致且安全无脚本执行风险。
