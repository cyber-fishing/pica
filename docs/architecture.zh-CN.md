# Pica 原生 Markdown 编辑器目标架构

> 文档性质：最终目标架构设计（全新绿地蓝图）。
> 标准基线：CommonMark 0.31.2，显式分层 GFM 与 Pica 扩展。
> 产品形态：Rust + GPUI 原生桌面编辑器，不使用 Electron、Tauri 或 WebView 作为编辑核心。

---

## 1. 设计目标与核心范式

Pica 要解决的是：让一份纯文本 Markdown 文件在**所见即所得写作、源码精修、大文档浏览、语法诊断与一键修复、跨格式导出、以及未来语言服务/AI 工具**中始终共享**唯一真相、零损耗、零分叉、亚毫秒响应**。

### 1.1 为什么彻底放弃“可变 DocumentTree 双主模型”

传统块编辑器（维护一套独立的 `BlockRecord` + `InlineTextTree` 树，在保存/切换模式时做 canonical 序列化并反算 source mapping）在 Markdown 场景存在四个结构性硬伤：

1. **双主模型脑裂**：一旦在渲染态修改块树，原始文本与 CST 立刻失效，不得不另写一套行内实时解析器，最终演变为多套解析器并存。
2. **无损与有损错配**：即便前端做了无损 CST，只要中间块树模型表达力低于完整 Markdown，就会被迫频繁降级到不可编辑的 `RawMarkdown` 黑盒，并在保存时整文件 canonical 重写，污染 git diff。
3. **坐标系与映射表爆炸**：被迫维护原始源码、规范化源码、干净文本、临时投影文本四五套坐标与逐字节稠密数组，映射规则与序列化器极易漂移。
4. **性能与生命周期陷阱**：依赖全文序列化快照做 Undo/选区同步、为每块和每个表格单元格创建重型 UI Entity，在大文档上产生 $O(N)$ 按键开销和跨块选区/树重建崩溃风险。

### 1.2 新范式：Buffer-First + 增量 CST + 统一投影

Pica 新架构确立单一铁律：

> **不可变 `Rope` 文本缓冲是整个系统唯一的持久化与运行时真相。一切结构、样式、隐藏标记、2D 表格、公式/图片卡片、高亮、诊断和导出，都是 `Rope + 增量 CST` 的纯函数投影。**

- **编辑** = 纯函数命令读取 `(Rope, RedCst, Selection)`，生成原子 `Transaction` 作用于 `Rope`；
- **渲染态 vs 源码态** = 同一份 `EditorState` 上的两种 `DisplayMap` 投影策略（`LiveWysiwyg` 与 `RawSource`）；
- **保存** = 直接将 `Rope` 原样写入磁盘，零重写、零丢字节、最小化 git diff；
- **导出** = 直接遍历同一份 `SyntaxDocument` CST 生成目标格式，彻底消除外部 Markdown 解析器分叉。

---

## 2. 总体数据流

```text
User Input / Key / Pointer / IME / Widget Action
        │
        ▼
Pure Command Layer (pica-editor, 零 GPUI 依赖)
  (EditorState, Command) → Transaction { edits, next_selection, origin }
        │
        ▼
┌─────────────────────────────────────────────────────────────┐
│ EditorState (不可变 / Copy-on-Write 结构共享)                  │
│  ├─ Rope (SumTree: UTF-8 / UTF-16 / Line / Anchor 摘要)       │
│  ├─ UndoHistory (O(1) CoW Rope 快照 + 反向 Transaction)       │
│  ├─ Incremental Green/Red CST + ReferenceIndex              │
│  └─ Layered Diagnostics + QuickFix (全部锚定 BufferOffset)    │
└─────────────────────────────────────────────────────────────┘
        │
        ├──────────────────────────────┬────────────────────┐
        ▼                              ▼                    ▼
DisplayMap (ProjectionPolicy)   Export Pipeline       LSP / AI CLI
  ├─ LiveWysiwyg (渲染编辑态)     CST → HTML           直接消费 CST、
  ├─ RawSource   (源码编辑态)     CST → PDF            ReferenceIndex、
  └─ Split View  (同缓冲双视图)    CST → Pandoc AST     Diagnostics
        │
        ▼
HeightSumTree + ShapedLine LRU Cache (O(log N) 双向视口虚拟化)
        │
        ▼
Single GPUI EditorView Entity (1 FocusHandle + 1 EntityInputHandler)
  ├─ 统一文本 / 选区 / 光标 / 波浪线 / 内联原子盒绘制
  └─ Viewport-Mounted Islands (2D 表格 / 图片 / 公式 / Mermaid / Popover)
```

---

## 3. 状态分层与所有权

| 状态层 | 所在 Crate | 拥有内容 | 生命周期 | 明确不负责 |
| --- | --- | --- | --- | --- |
| `Rope` / `Buffer` | `pica-buffer` | 唯一文本字节、UTF-8/UTF-16/行号摘要、Anchor | 文档会话（CoW 版本化） | 语法、布局、GPUI |
| `UndoHistory` | `pica-buffer` | CoW `Rope` 版本指针、选区、合并时间戳 | 文档会话 | 重建 UI 实体 |
| `SyntaxTree` | `pica-markdown` | Green/Red CST、`ReferenceIndex`、`reference_epoch` | 随 `Rope` 增量更新 | 修改文本、操作 GPUI |
| `DiagnosticSet` | `pica-markdown` | 块内/文档级/嵌入式诊断与 `QuickFix` | 按 `GreenNode` / epoch 缓存 | 篡改标准 CST |
| `EditorState` | `pica-editor` | `Buffer` + `SyntaxTree` + `SelectionSet` + `UndoHistory` | 编辑器核心真相 | 滚动画布与视口像素 |
| `DisplayMap` | `pica-editor` | `ProjectionPolicy`、折叠/替换区间树、视觉块模型 | 随 `EditorState` + 光标局部更新 | 持有第二份文档文本 |
| `ViewportState` | `pica-editor` / `pica-ui` | `HeightSumTree`、`ShapedLine` LRU、展开/Popover 态 | 视图瞬态 | dirty 文档、进入 Undo |
| `EditorView` | `pica-ui` | 单 `FocusHandle`、单 `EntityInputHandler`、GPUI 绘制 | 窗口生命周期 | 自行猜测 Markdown 语义 |
| `ExportPipeline` | `pica-export` | CST → HTML / PDF / Pandoc AST 渲染器 | 单次导出任务 | 反向修改编辑器状态 |

### 3.1 持久状态与瞬态严格分离

- 只有提交到 `EditorState` 的 `Transaction` 才能改变文档内容、置位 `dirty` 并压入 Undo 栈。
- 光标移动触发的定界符显露、诊断摘要展开/折叠、浮动链接/图片 Popover 开关、HTML `<details>` 展开、视口滚动与高度实测更新都属于 `ViewportState` 瞬态：**只触发对应视觉块的布局/绘制刷新，绝不产生 `Transaction`，绝不 dirty 文档，绝不污染 Undo**。

---

## 4. 文本缓冲、事务与 O(1) CoW 撤销

### 4.1 `Rope`（多维摘要 `SumTree`）

底层文本采用 Copy-on-Write B-tree `Rope`（与 Zed `rope`/`sum_tree` 同类设计），每个内部节点摘要保存：

- `len_utf8: usize`（UTF-8 字节长度）；
- `len_utf16: usize`（UTF-16 code unit 长度，服务 macOS/Windows IME）；
- `lines: usize`（换行数，同时支持 LF 与 CRLF 原样保留）；
- `first_line_len` / `last_line_len` / `max_line_len`。

带来的核心保证：
- 插入、删除、切片、行号↔字节互转、UTF-8↔UTF-16 互转全部 **$O(\log N)$**；
- 保留文件原始换行符（LF/CRLF）、缩进偏好与所有空白字节；
- 克隆任意历史版本是 **$O(1)$ 的 `Arc` 指针复制**。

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

所有结构化编辑（打字、回车续写列表/引用/Callout、退格剥离标记、`Tab`/`Shift-Tab` 缩进、加粗/斜体快捷键、表格增删行列、粘贴规范化、诊断一键修复）均为纯函数：

```text
command(&EditorState, Args) -> Option<Transaction>
```

完全不依赖 GPUI，可在纯 Rust 内存中以毫秒级运行数千个单元测试与随机模糊测试（Property Fuzzing）。

### 4.3 O(1) 结构共享撤销与重做

- `UndoHistory` 保存 `(Rope, SelectionSet, timestamp, group_id)`（利用 `Rope` 的 CoW 结构共享，保留 1,000 步历史仅占用增量字节内存，不再复制整篇 `String`）。
- Undo / Redo 只需将当前 `Rope` 切换至目标版本，增量更新 CST 与受影响的视口缓存：**零实体销毁重建，零聚焦丢失，彻底消灭全树重建导致的崩溃隐患**。

---

## 5. 统一增量语法前端

详细设计见 [Markdown 统一增量语法前端技术设计](markdown-frontend.zh-CN.md)。架构级核心约束如下：

1. **Span-based 无损词法**：连续普通文本合并为单个 Span Token（而非逐 Unicode 字符分配结构体），叶子长度之和精确等于 `Rope` 长度，内存开销压至 ~2–4 B/char。
2. **Open-Container Stack 增量块解析**：严格实现 CommonMark Appendix A 容器栈，并集成 GFM 与 Pica 块级扩展；采用不可变相对长度 `GreenNode`（`Arc` 共享），编辑时仅重算受影响的顶层块并在干净同步点 $O(1)$ 复用其余全部子树。
3. **文档级 `ReferenceIndex` + 懒加载行内 CST**：块级解析同步提取引用/脚注定义并维护 `reference_epoch`；段落/标题/表格单元格的行内 CST 按 `(Arc<GreenBlock>, reference_epoch)` 懒计算与缓存，打开 10 MB 文件只解析视口内可见块。
4. **零 `RawMarkdown` 黑盒**：CST 完整表达所有标准与扩展节点及其开闭定界符；任意合法 CommonMark 结构（嵌套强调、任意起始序号的有序列表、嵌套子块、行内图片、引用内标题等）均可直接呈现与编辑。

---

## 6. 坐标系与 `DisplayMap` 统一投影

### 6.1 全系统仅保留两套核心坐标

| 坐标类型 | 类型封装 | 含义 | 消费者 |
| --- | --- | --- | --- |
| `BufferOffset` | `struct BufferOffset(usize)` | `Rope` 中的 UTF-8 字节偏移 | `Transaction`、选区、光标、CST、诊断、Undo、书签、LSP |
| `DisplayPoint` / `DisplayOffset` | `struct DisplayOffset(usize)` | 经 `DisplayMap` 折叠/替换/软折行后的视觉坐标 | 文本排版、命中测试、光标与选区绘制 |

- **强类型隔离**：禁止裸 `usize` 跨层裸传；`BufferOffset` 与 `DisplayOffset` 在类型系统层面不可混用。
- **UTF-16 边界封装**：仅在 GPUI `EntityInputHandler` 入口/出口通过 `Rope` 的 $O(\log N)$ UTF-16 摘要即时转换，核心层永不出现 UTF-16。
- **映射结构**：`DisplayMap` 内部使用分段线性 `SumTree` 仅记录折叠/替换区间的长度差，双向映射复杂度 **$O(\log K)$**（`K` 为折叠/替换区间数），彻底淘汰逐字节 `Vec<usize>` 数组。

### 6.2 多视图模式统一为 `ProjectionPolicy`

- **`ProjectionPolicy::LiveWysiwyg`**：折叠非聚焦节点的语法定界符与容器前缀，将表格/公式/Mermaid/独立图片投影为 Block/Inline Widget。
- **`ProjectionPolicy::RawSource`**：零折叠（`BufferOffset == DisplayOffset`），全量显示原始 Markdown 字节 + CST 语法着色 + 行号槽 + 精确诊断波浪线。
- **0ms 切换与原生分屏**：切换渲染/源码模式只需替换视图上的 `ProjectionPolicy` 与 `DisplayMap`，**零重解析、零重建状态、选区与滚动位置按 `BufferOffset` 精确锚定**；同一份 `EditorState` 可同时挂载左右双视图实现原生实时分屏。

---

## 7. WYSIWYG 交互与轻量化 Interactive Islands

Buffer-First 架构下，通过 **“视觉块盒模型 + 光标响应投影 + 轻量化 Island + 纯函数结构命令”** 实现媲美甚至超越传统块编辑器的所见即所得体验：

### 7.1 块级容器呈现与结构化命令

- 标题（`# `）、引用（`> `）、Callout（`> [!NOTE]`）、无序/有序/任务列表（`- `、`1. `、`- [x] `）、脚注定义（`[^id]: `）的行首标记由 `DisplayMap` 折叠，视觉块携带对应布局盒模型（字号、左缩进、引用竖条、Callout 卡片框、列表符号/复选框）。
- 软折行发生在视觉块内容宽度内，天然对齐缩进边界。
- 键盘结构命令（纯函数 `Command → Transaction`）：
  - `Enter`：按当前 CST 祖先栈自动续写列表项/引用/Callout 前缀，空列表项则自动反缩进或退出容器；
  - `Backspace`：在视觉行首剥离容器前缀（例如把列表项/标题降级为段落），或自然合并到上一块；
  - `Tab` / `Shift-Tab`：整体缩进或反缩进当前列表项（或跨多行选区）；
  - 复选框点击：直接提交 1 字节 `Transaction`（`[ ] ↔ [x]`）；
  - **尊重局部风格**：命令检查 CST 原始 token，保留原有列表符号（`-`/`*`/`+`）、强调符号（`*`/`_`）与行尾风格（LF/CRLF）。

### 7.2 行内语法展开与防排版抖动策略

- **短定界符（`**`、`*`、`` ` ``、`~~`、`^`、`~`）**：光标离开节点时折叠定界符、呈现富文本样式；光标触碰或进入节点范围时原地柔和显露定界符；光标位于闭合标记内侧（`**bold|**`）与外侧（`**bold**|`）天然对应不同 `BufferOffset`，无需任何虚拟亲和力 hack。
- **长元数据（链接 URL、图片路径/属性、脚注 ID）**：聚焦时**不把超长 URL 直接塞回段落正文引发整段折行剧烈抖动**，而是在该 CST 节点处弹出锚定的**轻量化浮动 Popover**，直接编辑 `Rope` 中对应 URL/Title/Alt 的精确 `BufferOffset` 区间。
- **格式化快捷键（`Cmd+B` / `Cmd+I` / `Cmd+E` / `Cmd+K`）**：纯命令检查选区是否被对应 CST 节点包裹，执行原子包裹或剥离定界符的 `Transaction`。

### 7.3 富媒体与 2D 表格 Islands

- **2D Pipe Table Island**：
  - `DisplayMap` 将整张 `Table` CST 节点的 `Range<BufferOffset>` 投影为一个视口内挂载的 2D 表格组件；
  - 每个单元格直接绑定其 CST `TableCell` 的 `Range<BufferOffset>`，**不维护独立的 `TableData` 副本**；
  - 单元格内输入 `|` 自动转义为 `\|`，换行转为 `<br>`；
  - 当光标位于 `Table` CST 节点内时，`TableNavPolicy` 接管 `Tab`/`Shift+Tab`/`Up`/`Down` 做按列按行导航；增删/对齐行列均通过纯函数 `table_rewrite(&Rope, &RedCst, op) -> Transaction` 完成。
- **块级公式（`$$...$$`）与 Mermaid**：未聚焦时渲染缓存的原生 SVG（`ratex-svg` / `mermaid-rs-renderer`）；聚焦时以“源码编辑区 + 实时预览”形态展开，直接编辑 `Rope` 中对应源码区间。
- **内联原子盒（`$x^2$`、内联图片、脚注角标）**：向 GPUI `shape_text` 提供精确测量宽高的内联占位 run，在 `paint` 阶段按 `position_for_index` 精确定位绘制缓存 SVG/纹理/角标；跨原子盒框选与复制直接提取原始 `Rope` 文本（如 `$x^2$`）。
- **外部粘贴**：独立 `PasteNormalizer` 将 HTML/图片/富文本转为规范 Markdown 后以单个 `Transaction` 写入 `Rope`（代码块内则按纯文本原样写入）。

---

## 8. 单一 GPUI `EditorView`、测量与双向视口虚拟化

### 8.1 彻底消灭“每块一个 GPUI Entity”

整个编辑区仅由 **1 个 `EditorView` GPUI Entity** 承载，拥有 **1 个 `FocusHandle`** 与 **1 个 `EntityInputHandler`**：

- 跨块拖选、跨块键盘扩展选区、`Cmd+A`、跨块复制/剪切/粘贴、跨块 IME 输入、多光标均为**原生能力**，彻底消除多 Entity 焦点接力与跨块选区拼装逻辑；
- 复杂交互控件（表格、图片工具栏、公式/Mermaid 预览、浮动 Popover）仅对视口内可见项按需轻量挂载，离开视口即回收，文档规模增长不导致 Entity 数量爆炸。

### 8.2 统一双向视口虚拟化（渲染态与源码态共享）

- **布局单元**：渲染态按顶层视觉块（Visual Block），源码态按逻辑行（或固定行块）。
- **`HeightSumTree`**：维护每个布局单元的估算/实测高度与失效标记：
  - 未挂载单元使用便宜、内容感知、宽度相关的高度估算（共享统一 `content_width` 与 `viewport_width`）；
  - 已挂载单元布局完成后回填精确高度，覆盖估算；
  - `scroll_y → 可见起始项` 与滚动条总高查询均为 **$O(\log N)$**。
- **`ShapedLine` 与 `TextRun` LRU 缓存**：
  - 缓存键为 `(GreenNodePtr, content_width, theme_rev, active_reveal_local_range)`；
  - **光标闪烁、普通滚动、hover 与其他块编辑均命中缓存，零重新 shaping、零重新分词**；
  - 源码模式行号仅对视口内可见行（~40 行）按需 shape 和绘制。

---

## 9. 分层诊断、QuickFix 与未闭合防级联契约

诊断系统彻底与标准语义解析解耦：**诊断是建立在不可变无损 CST 与 `ReferenceIndex` 之上的纯分析通道，永远锚定真实的 `Range<BufferOffset>`，绝不对剥离后的可见显示文本做猜测性重解析。**

### 9.1 三层诊断模型

1. **结构与定界符层（块内同步、按 `GreenNode` 缓存）**：
   - `VMD001`（Error）：未闭合代码围栏；
   - `VMD002`（Error）：未闭合块级公式 `$$`；
   - `VMD003`（Warning）：严格模式下可疑未闭合行内代码 `` ` ``；
   - `VMD004`（Warning）：严格模式下可疑未闭合行内公式 `$`（内置常见货币模式过滤，避免正常金额如 `$100` 误报）。
2. **文档级语义层（依赖 `ReferenceIndex`，仅在 `reference_epoch` 变更时重算）**：
   - `VMD101`：悬空链接/图片引用定义（`[text][missing]`）；
   - `VMD102`：未定义或未使用的脚注（`[^id]`）；
   - `VMD103`：重复定义的引用/脚注 ID；
   - `VMD104`：Pipe Table 行列数不对齐。
3. **嵌入式子语言与资源层（按块缓存或后台异步校验）**：
   - `VMD201`：LaTeX 公式语法错误（`ratex-parser` 偏移直接映射到 `BufferOffset`）；
   - `VMD202`：Mermaid 语法错误（精确映射到块内出错行）；
   - `VMD203`：本地相对路径图片/文件断链（后台异步校验，按版本回写，不阻塞 UI）；
   - `VMD204`：不安全 HTML 标签/属性被安全过滤提示。

### 9.2 未闭合围栏/公式块的防级联组合契约（架构强约束）

为同时满足 **“写作零惊吓”** 与 **“语义 100% 统一、绝不篡改标准文法”**，必须同时实施以下两项机制的组合：

1. **输入期：容器感知的自动配对补全（Command Layer）**
   - 当光标位于块首（允许 0–3 空格，自动识别并继承外层 `> ` / 列表缩进前缀），不在已有代码块或公式块内部，键入 ```` ```[lang] ````、`~~~[lang]` 或 `$$` 后按 `Enter` 时，通过单次原子 `Transaction` 插入：
     ```text
     \n<container_prefix>\n<container_prefix><closing_fence>
     ```
     并将光标置于中间行内容起点。
   - **防误补护栏**：若同容器下方已存在孤立的匹配闭合围栏（例如用户在旧代码上方补开围栏），则抑制自动补全，避免产生多余围栏。
   - **退格清理**：在刚自动生成的空围栏内直接按 `Backspace` 时，连带清理自动插入的空闭合行。
2. **损坏态 / 手动删掉闭合围栏：严格 CST + 单点非级联诊断 + 多策略 QuickFix**
   - **严格语义不妥协**：Parser 严格按 CommonMark / Pica 规范解析到容器结束或 EOF，确保渲染态、源码态与 HTML/PDF 导出语义完全一致。
   - **严格单点隔离**：CST 节点标记 `missing_close: true`，仅在开定界符的 `BufferOffset` 产生 **1 条** `VMD001` / `VMD002` Error，绝不对后续被吞入的行级联派生二次错误。
   - **多策略结构化 QuickFix（均以标准 `Transaction` 执行，可 `Cmd+Z` 撤销）**：
     1. **在首个合理断点闭合**（主操作）：在紧邻代码内容后的首个空行或疑似新块起点前，补入带同级容器前缀的闭合围栏；
     2. **在容器/文档末尾闭合**（保底操作）：在块尾补入闭合围栏；
     3. **取消围栏 / 转为纯文本**：移除或转义开围栏，立即恢复后文块结构。

### 9.3 三种呈现与对外接口

所有诊断经统一的 `DisplayMap::buffer_range_to_display_range` 投影：
- **未聚焦 WYSIWYG**：按顶层块聚合，仅显示 1 个克制摘要角标（数量 + 最高级别），点击展开详情或跳转到对应位置；未闭合围栏/公式块额外在块头提供主 QuickFix 按钮。
- **聚焦编辑态**：在当前块精确范围画波浪线并提供提示与一键 QuickFix。
- **源码模式**：在原始 `BufferOffset` 精确范围画波浪线，行号槽显示级别指示。
- **语言服务与 AI 生态**：同一套 `Diagnostic` 与 `CodeAction`（`Vec<TextEdit>`）直接序列化为 JSON，无缝对接未来独立 LSP 进程与 AI CLI。

---

## 10. 保存与统一导出

### 10.1 无损保存语义

- 无论在渲染态还是源码态，保存均**直接输出 `Rope` 的精确字节**。
- 保留未编辑区域的原始换行、空白、标记风格和引用定义位置，最小化版本控制 diff。

### 10.2 统一 CST 导出（彻底淘汰 `pulldown-cmark` 与正则改写）

- **HTML 导出**：`pica-export` 直接遍历 `pica-markdown` 的 CST + `ReferenceIndex` 生成语义 HTML，内联集成 `ratex-svg`（LaTeX）、`mermaid-rs-renderer`（Mermaid）、Tree-sitter 代码高亮、Callout、脚注与安全 HTML 过滤。**不引入第二套 Markdown 解析器，不做行级字符串改写**，从根源锁死编辑器与导出语义 100% 一致。
- **PDF 导出**：
  - 优先评估/支持**纯 Rust 原生排版路径**（由同一 CST 生成 Typst 文档并本地离线编译 PDF），实现无外部浏览器依赖、亚秒级、高质量原生 PDF；
  - 如需与导出 HTML 像素级一致的网页打印能力，可保留本地 Chromium/Edge（无 shell 插值，独立工作线程）作为可选后端。
- **Pandoc 额外格式（DOCX / EPUB / ODT / RTF / LaTeX）**：
  - 不再把原始 Markdown 交给语义存在差异的 `--from=markdown+...`；
  - 由 `pica-markdown` CST 直接序列化 **Pandoc JSON AST**（预渲染 Mermaid SVG、精准映射 Callout/表格/公式/脚注），通过参数数组调用 `pandoc --from=json`（不经 shell），明确处理未安装、取消与错误诊断。

---

## 11. Cargo Workspace 模块边界

为防止 UI 框架渗透回核心层并加速增量编译，项目必须组织为严格单向 DAG 的 Cargo Workspace：

```text
pica/
├── Cargo.toml                  # Workspace 定义与统一依赖版本管理
├── docs/                       # 架构与前端技术设计
├── crates/
│   ├── pica-buffer             # Rope(SumTree: UTF-8/UTF-16/Line/Anchor), Transaction, CoW Undo
│   ├── pica-markdown           # Span Lexer, 增量 Green/Red CST, ReferenceIndex, Layered Diagnostics & QuickFix
│   ├── pica-editor             # 无头 EditorState, SelectionSet, 纯函数 Commands, DisplayMap, HeightSumTree
│   ├── pica-export             # CST → HTML / PDF / Pandoc JSON AST + 资源与安全过滤
│   ├── pica-ui                 # 薄 GPUI 宿主: 单 EditorView, 虚拟化绘制, Islands, Theme/i18n/Config
│   └── pica-cli                # (后续) 无头校验 / 导出 / LSP / AI JSON 工具
└── apps/
    └── pica-desktop            # 桌面应用入口、系统菜单、文件关联、更新器
```

**依赖禁令（由编译器强制保证）**：
- `pica-buffer`、`pica-markdown`、`pica-editor`、`pica-export` **严禁依赖 `gpui`**；
- `pica-markdown` 不依赖文件系统、网络与渲染器；
- 即使底层 `gpui` 版本大幅演进，仅需适配 `pica-ui` 薄壳层。

---

## 12. 性能预算、安全与降级

### 12.1 性能目标

| 指标 | 目标 | 架构保障 |
| --- | --- | --- |
| 打开 10 MB / 10 万行 Markdown | < 100 ms 首屏可交互 | 增量块扫描 + 懒加载行内 CST + `HeightSumTree` 估算 |
| 大文档单次按键延迟（渲染/源码） | < 1 ms 核心更新 | $O(\log N)$ `Rope` 编辑 + 局部块重解析 + 单块缓存失效 |
| 渲染/源码模式切换 | < 5 ms（0 重解析） | 仅切换 `DisplayMap` 的 `ProjectionPolicy` |
| 滚动与光标闪烁帧率 | 稳定 120 fps | `ShapedLine` LRU 缓存命中，零重新 shaping / 分词 |
| 内存占用 | Token/CST ≤ 4 B/char | Span-based Lexer + `GreenNode` 结构共享 |

### 12.2 安全与隐私

- 正文不安全 HTML 默认做白名单语义净化，绝不执行任意正文脚本。
- 外部进程（Pandoc、可选 Chromium）严格使用参数数组，严禁 shell 字符串插值。
- 远程图片加载、文件路径校验与正文解析完全异步解耦，不阻塞主线程。
- 私有本地文档与个人配置不得未经明确授权发送至外部服务。

---

## 13. 实施里程碑与最终验收标准

### 13.1 自底向上里程碑

1. **M1 — `pica-buffer` + `pica-markdown`**：完成 `Rope`、`Transaction`、CoW Undo、Span Lexer、Open-Container Stack 增量 Green/Red CST（CommonMark 0.31.2 + GFM + Pica）、`ReferenceIndex` 与三层诊断/QuickFix。
2. **M2 — `pica-editor` 无头内核**：完成 `EditorState`、`DisplayMap`（`LiveWysiwyg` & `RawSource`）、`HeightSumTree`、结构化编辑命令（含自动配对、表格重写、列表/引用/Callout 操作）与完整无头测试。
3. **M3 — `pica-export` 统一导出**：完成基于 CST 的 HTML、PDF 与 Pandoc JSON AST 导出。
4. **M4 — `pica-ui` 单视图 GPUI 宿主**：跑通单 `EditorView`、统一虚拟化、IME、跨块选区、0ms 模式切换与分屏、诊断三态呈现与 QuickFix 交互。
5. **M5 — Islands 与产品化**：接入 2D 表格 Island、公式/Mermaid/图片实时预览与浮动 Popover、工作区大纲、主题、中英文 i18n、打包与更新。

### 13.2 最终验收矩阵

- **语法与增量正确性**：CommonMark 0.31.2 官方 652/652 全绿；GFM/Pica 独立正反向测试全绿；任意随机编辑 Fuzz 证明 **增量 CST 与全量重解析 100% 同构**；任意输入通过 CST 叶子拼接精确还原原始字节。
- **无损与坐标**：保存精确保留未编辑区域原始字节（含 CRLF）；中文/Emoji/组合字符下 `BufferOffset ↔ DisplayPoint ↔ UTF-16` 选区、IME、跨块剪贴与 Undo/Redo 零偏差。
- **诊断与防级联**：自动配对在嵌套引用/列表中行为准确且带防误补护栏；损坏态严格按规范解析、单点报错不级联、三种 QuickFix 均可执行并可撤销；合法文本零误报。
- **性能与统一导出**：10 万行文档在渲染态、源码态与分屏态均流畅滚动与低延迟输入；编辑器呈现与 HTML/PDF/Pandoc 导出语义完全一致。
