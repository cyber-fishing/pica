# Pica 原生 Markdown 编辑器目标架构

> 文档性质：最终目标设计，而非当前实现快照。
> 标准基线：CommonMark 0.31.2，显式 GFM/Pica 扩展。
> 产品形态：Rust + GPUI 原生桌面编辑器，不使用 WebView 作为正文编辑核心。

## 1. 设计目标

Pica 要解决的不是单独“解析 Markdown”或“显示 Markdown”，而是让一份可编辑源码在以下场景中始终保持一致：

- 所见即所得的块级编辑；
- 聚焦后临时显露源码和控件；
- 完整 Markdown 源码编辑；
- 精确高亮、局部诊断和未来语言服务；
- 保存、撤销、选区和跨模式切换；
- 大文档滚动、测量与按需挂载；
- HTML、PDF 和可选多格式导出。

最终系统必须避免“导入器、inline 渲染器、高亮器和诊断器各自理解一套 Markdown”。独立导出后端必须通过语义对照与编辑器保持一致，但不向编辑器反向提供另一套语法事实。CommonMark 兼容是正确性基础，统一语法信息驱动原生编辑体验才是产品目标。

## 2. 总体数据流

```text
Markdown Source Buffer
        │
        ▼
Lossless Lexer
  每个 Unicode scalar 的 token、trivia、原始 UTF-8 span
        │
        ▼
CommonMark / GFM / Pica Parser
  块容器树 + 行内 CST + 引用解析 + 方言规则
        │
        ▼
SyntaxDocument
  节点身份、SourceSpan、定界符/内容范围、tokens、references、diagnostics
        │
        ├──────────────────────────────┐
        │                              │
        ▼                              ▼
Native Document Adapter          Source Analysis Adapter
  BlockRecord                    字面文本的 TextRun decoration
  InlineTextTree                 诊断范围
  TableData / Math / Image       hover、引用和脚注索引
  RawMarkdown fallback           可序列化分析结果
        │                              │
        ▼                              ▼
DocumentTree                     Source Text Element
  唯一结构所有者                   原样 source buffer + overlay
        │
        ▼
Block Runtime + Presentation Projection
        │
        ├─ 普通渲染呈现
        ├─ 临时编辑投影
        └─ 字面源码呈现
        │
        ▼
BlockPresentation.measure + Viewport Windowing + GPUI Paint
```

Parser 不直接操作 GPUI，GPUI 不重新判断 Markdown 语义。CST 是语法事实来源，DocumentTree 是可变文档结构所有者，Block Runtime 是交互与临时呈现状态所有者。

## 3. 状态分层与所有权

| 状态层 | 拥有内容 | 生命周期 | 明确不负责 |
| --- | --- | --- | --- |
| Source Buffer | 当前原始或 canonical Markdown 文本 | 一次文档/源码编辑会话 | GPUI 布局和控件状态 |
| SyntaxDocument | CST、tokens、trivia、span、引用和诊断 | 一次分析 revision | 直接修改文档结构 |
| DocumentTree | root 顺序、parent/child、UUID、可见 DFS | 文档运行时 | 文本度量和主题绘制 |
| BlockRecord / InlineTextTree | 可序列化块与行内内容 | 持久文档状态 | focus、IME、disclosure |
| Block Runtime | caret、selection、IME、投影、缓存 | GPUI entity 生命周期 | 擅自改变持久内容 |
| Presentation Snapshot | 一次布局/绘制使用的显示文本和映射 | 一次呈现 revision | 成为第二份文档事实 |
| Export Model | 保存用 Markdown 与输出资源上下文 | 一次导出任务 | 反向修改编辑器状态 |

### 3.1 DocumentTree 是唯一结构所有者

所有 root 顺序和 parent/child 结构变更必须经过 DocumentTree，优先通过一个结构事务批量完成。事务结束时统一重建：

- 可见 DFS 快照和反向索引；
- parent/content UUID 链接；
- list ordinal、render depth 和 ancestry；
- grouped row 等结构查询信息。

其他模块不得分别修补这些元数据，也不得在结构 revision 改变后复用旧行索引。

### 3.2 持久内容与临时状态分离

`BlockEvent::Changed` 表示文档内容改变，必须进入 dirty/undo 流程。`BlockEvent::PresentationChanged` 只表示高度或绘制状态改变，只使布局失效，不得 dirty 文档或增加内容撤销项。

诊断展开、HTML 展开、图片控件、焦点和 delimiter 投影都属于后者。

## 4. 统一语法前端

完整设计见 [Markdown 统一语法前端技术设计](markdown-frontend.zh-CN.md)。系统级约束如下：

1. Lexer 无损覆盖全文，空白、换行、CRLF 和非法标记均有原始 span。
2. Parser 先建立 CommonMark 块容器树，再在相应块内容范围解析行内 CST。
3. 标准、GFM 和 Pica 扩展分层，扩展不得改变标准模式的语义。
4. 节点保留编辑器需要的定界符、内容、属性范围和节点元数据，而不只是 HTML 所需信息。
5. 未被完整识别的候选标记保持普通文本，不留下半套样式或伪造错误。
6. 高亮、诊断和 Native Adapter 必须消费同一 SyntaxDocument。

## 5. Native Document 构建

Native Adapter 是 SyntaxDocument 到原生可变文档的唯一目标入口：

```text
块 CST   → BlockRecord + 父子关系 + 原生组件数据
行内 CST → InlineTextTree fragments + style/link/image/math 数据
引用表   → link/image/footnote registries
```

适配器不得把已经理解的行内源码再次交给另一个 parser 猜测。无法安全映射的结构进入 Raw Markdown fallback，保留对应原始源码和边界。

### 5.1 直接映射原则

- Heading、Paragraph、List、Quote、Code 等映射为对应原生块。
- Emphasis、Strong、CodeSpan、Link、Image 等直接生成行内片段和属性。
- Table 生成可序列化 TableData；cell 仍是独立 Block entity，不是 DocumentTree 节点。
- Math/Mermaid 使用 Parser 给出的 body 和 delimiter 范围，渲染器不重新扫描。
- 引用定义既有可查询 registry，也必须有可保存的源码表示，不得导入后消失。

### 5.2 Raw fallback

当原生模型或 canonical serializer 无法安全表达节点时，选择能够完整保存语义的最小安全块范围作为 Raw Markdown。fallback 不得：

- 删除或重写原文；
- 自动产生标准语法错误；
- 级联把无关兄弟块全部标记为错误；
- 以“以后可能支持”为理由丢弃结构信息。

## 6. Block 的三种呈现

同一个持久块可以有多种呈现，但呈现不是文档内容。

### 6.1 普通渲染呈现

显示 clean inline content、块样式和原生组件。普通阅读状态应尽量克制，不显示所有源码 delimiter 和编辑控件。

### 6.2 临时编辑投影

聚焦、点击或进入特定编辑状态时，投影可以显露：

- inline emphasis/link/code/math delimiter；
- 图片属性、Math/Mermaid source；
- code language、table cell 编辑控件；
- 局部诊断详情。

投影可以定义为：

```text
project(BlockRecord, SyntaxNode, FocusState) → ProjectedBlock
```

`ProjectedBlock` 必须同时提供显示文本、样式范围和 projected ↔ clean 映射。它只存在于运行时，不写回 BlockRecord。

### 6.3 字面源码呈现

源码模式直接显示 source buffer。token 和 diagnostic 只添加 decoration，不参与生成显示字符串，因此空白、换行、非法语法和 Raw fallback 都能原样显示。

## 7. 测量、滚动与 GPUI 挂载

### 7.1 统一尺寸协议

每种块通过同一协议向布局系统提供尺寸：

```rust
fn measure(
    &self,
    context: BlockLayoutContext,
    theme: &Theme,
) -> BlockMeasurement;
```

`BlockLayoutContext` 至少区分：

- `content_width`：真实居中正文栏宽，决定 wrapping 和块高度；
- `viewport_width`：视口上限，服务于需要限制显示尺寸的媒体内容。

测量和绘制必须消费同一个 content width，禁止一个按正文栏、另一个按整个窗口计算。

### 7.2 两级几何

1. 未挂载行使用便宜、内容感知、宽度相关的高度估算，提前建立完整滚动范围。
2. 已挂载行使用真实 GPUI layout bounds 计算精确 stride，并替换估算。

估算用于滚动几何，真实 bounds 是挂载行的权威结果。系统不得为了获得滚动条总高而挂载全部块。

### 7.3 视口与 focused island

只挂载 viewport、overdraw 和保持 caret 所需的 focused island。离屏 focused row 必须维持必要状态，但不能因此扩大为全文挂载。

### 7.4 缓存身份与失效

目标缓存键必须能区分：

- Block 身份和结构 revision；
- 内容 revision 与呈现 revision；
- 布局宽度和影响字体的主题 revision。

callout、footnote 等组合视觉行以视觉行 owner 为缓存身份。组内任意块改变，都必须定位并使整个视觉行的 stride 失效。

## 8. 坐标系统与映射

| 坐标类型 | 所属文本 | 消费者 |
| --- | --- | --- |
| Original Source Span | 导入时的原始 Markdown | Lexer、CST、原始诊断 |
| Canonical Source Offset | 原生树序列化后的 Markdown | 跨模式选择、撤销、保存映射 |
| Clean Display Offset | 普通 inline 可见文本 | 普通呈现和 clean 样式 |
| Projected Display Offset | 临时显露 delimiter 的文本 | 编辑 caret、selection、IME、局部 decoration |

内部编辑坐标统一使用 UTF-8 **byte offset**。UTF-16 code unit 只允许出现在 GPUI IME 等外部接口边界，并立即显式转换。不得使用字符数或显示列代替 byte offset。

目标实现应使用不同类型或显式 wrapper 区分坐标，禁止把 `usize` 在各层无声传递。序列化与 source mapping 必须同源生成，避免两个实现分别猜测 fence、prefix、indent 和 table 格式。

## 9. 编辑事务与撤销

一次编辑事务按以下顺序处理：

1. 在当前正确坐标系中确定 replacement range。
2. 修改持久文本或块内容。
3. 若是跨块结构变化，交由 Editor/DocumentTree 集中执行。
4. 更新关联 table data、引用 registry 和内容 revision。
5. 使受影响 SyntaxDocument、显示映射和测量缓存失效。
6. 产生 Changed 或 PresentationChanged，并调度绘制。

撤销的初始正确性方案可以保存完整 canonical source 和 source-coordinate selection；恢复时重新建立 CST 和 DocumentTree。未来增量撤销只有在等价回归全部通过后才能替换它。

## 10. 块级诊断与语言服务

### 10.1 诊断边界

诊断归属于产生它的最小语法块或扩展结构。一个 malformed block 不得向后续兄弟块级联报错。

### 10.2 三种呈现策略

- 普通 WYSIWYG：每块一个克制摘要，显示数量和最高严重级别，可展开。
- 聚焦编辑：显示当前块精确 range 和建议。
- 源码模式：在原始 source span 上显示精确 decoration。

诊断从原始 span 映射到 projected display 后才能绘制，不能直接套坐标。Raw fallback、合法 unmatched delimiter 和独立 code highlighting 不得自动制造伪诊断。

### 10.3 语言服务演进

统一分析结果首先支持编辑器内 diagnostics、hover、引用/脚注跳转和可序列化 JSON。独立 LSP 进程与 AI CLI 是同一核心的后续接口，不另建语法实现。

## 11. 保存与导出

### 11.1 保存语义

- 渲染模式保存 DocumentTree 的 canonical Markdown。
- 源码模式逐字保存当前 raw source buffer。
- 从原始文件进入渲染模式后，canonical serialization 不承诺与导入字节完全相同。
- Raw fallback 和源码模式必须保留其承诺范围内的原始内容。

### 11.2 HTML/PDF

导出从保存用 Markdown 开始，使用面向浏览器的输出适配器和主题资源。HTML 与 PDF 共用 themed print HTML；PDF 由本地 Chromium 系浏览器生成。

导出后端与编辑器绘制可以不同，但支持的语法语义必须一致。新增语法必须同时定义编辑器呈现和导出行为。

### 11.3 Pandoc

DOCX、EPUB、ODT、RTF、LaTeX 等额外格式交给可选本地 Pandoc：

- 输入是已保存 Markdown 文件；
- 使用参数数组，不经过 shell；
- 明确 resource path、错误、取消和未安装状态；
- 对 Pica 扩展先做明确支持判断或预处理；
- 不进入 Lexer、Parser、DocumentTree 或 GPUI 核心依赖。

## 12. 性能演进

性能优化按正确性层级推进：

1. **正确性优先**：逐字符 token、全量分析、完整规范与 round-trip 测试。
2. **消除重复工作**：按 source revision 缓存 SyntaxDocument，复用引用索引和 decoration，绘制时不重新解析。
3. **局部失效**：按受影响块/容器重分析，并保持引用定义变化的全局影响可被追踪。
4. **存储优化**：有 profiling 证据后再合并 Text token、使用 arena 或紧凑 NodeId。
5. **持续虚拟化**：viewport windowing 与解析缓存各自独立优化，不能用视口挂载掩盖重复全文分析。

任何优化都必须保持无损、标准语义、坐标和编辑回归不变。

## 13. 安全与降级

- 不安全 HTML 和不支持结构使用 Raw fallback，不执行任意正文脚本。
- 外部资源加载与正文语义分析分离。
- Pandoc、Chromium 等进程使用显式参数和可诊断错误，不做 shell 插值。
- 扩展解析失败优先退回原文，不能因追求严格而破坏 CommonMark 合法文本。
- 私有文档和本地配置不得被分析、测试或更新功能擅自发送到外部服务。

## 14. 最终验收定义

目标架构完成必须同时满足：

### 语法与保真

- CommonMark 0.31.2 官方案例全部通过；GFM/Pica 扩展有独立测试。
- 任意 token 流可按 span 重建原文，覆盖 Unicode、CRLF、空白行和非法输入。
- Native Document 经 canonical serialization 和 reparse 后无未解释的实质语义差异。
- Raw fallback 可验证地保留源码。

### 原生编辑

- 生产导入由统一 SyntaxDocument 构建，不再重复解析 inline 语义。
- 渲染/源码切换、选择、IME、Enter、Backspace、paste 和 undo/redo 坐标一致。
- 表格 cell、引用 registry、图片和脚注在两种模式下保持一致。

### 呈现与性能

- 普通呈现、临时投影和字面源码互不污染持久状态。
- 投影/disclosure 只触发布局失效，不 dirty 文档。
- 测量和绘制共享宽度；大文档无需全文挂载即可形成稳定滚动几何。
- 普通 repaint 不触发重复全文语法分析。

### 诊断与导出

- 诊断块级隔离，Raw fallback 和合法文本无伪错误。
- HTML/PDF 与编辑器语义一致；每种发布的 Pandoc 格式完成真实文件验证。
- 全部已发布流程都有实际回归测试，而不是仅有接口和参数测试。

## 附录：当前实现与目标的差异（非目标约束）

截至 2026-11-24：

- CommonMark 0.31.2 官方语义基线已达到 652/652。
- Native Adapter 能直接构建原生块和行内数据，并在测试中挂载真实 DocumentTree；生产导入仍使用旧 `editor/document.rs`。
- 当前生产高亮/诊断仍主要消费近似 MarkdownParser，而非统一 CST。
- BlockPresentation、两级测量、临时投影和块级诊断摘要已具备部分目标实现。
- 当前 canonical 基线为 622 个官方案例 byte-identical，30 个仅末尾 Raw HTML 最终换行不同；这些数字不是生产迁移完成证明。
- Pandoc 后端已有参数封装，尚未接入完整菜单和真实发布格式验收。

迁移期间允许旧链路暂时存在，但最终不得以“旧链路仍可工作”为由保留两套永久语法事实来源。实际测试例外和已知故障见 [CONTRIBUTING.md](../CONTRIBUTING.md)。
