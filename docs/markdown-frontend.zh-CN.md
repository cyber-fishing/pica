# Pica Markdown 统一语法前端技术设计

> 文档性质：最终目标设计。
> 首要标准：CommonMark 0.31.2。
> 核心消费者：Pica Native Document、GPUI Block 呈现、源码编辑和块级诊断。

## 1. 为什么需要统一语法前端

Pica 的渲染编辑、临时源码投影、源码高亮、诊断、保存和导出都依赖 Markdown 边界。如果这些路径分别扫描字符串，会出现：

- 渲染与源码模式对同一标记的理解不同；
- 高亮范围与真实语法节点不一致；
- 链接、公式、代码和空白具有不同边界规则；
- 一个语法修复需要修改多套实现；
- source mapping、选区和撤销难以保持一致。

因此 Lexer 和 Parser 可以在实现上分阶段，但在架构上必须组成**统一语法前端**：一次分析产生足够的信息，直接支撑原生渲染、源码装饰、诊断和编辑映射。

## 2. 设计原则

1. **统一事实来源**：只有统一 Parser 判断 Markdown 语义，下游不重新猜测。
2. **原生优先**：CST 首先服务 GPUI/DocumentTree，而不是只服务 HTML 测试。
3. **无损可恢复**：所有 token、节点和 fallback 都能追溯原始 UTF-8 source span。
4. **标准优先**：先完成 CommonMark，再叠加 GFM 和 Pica 方言。
5. **默认普通文本**：候选结构未完整成立时保持 Text，不擅自改写或报错。
6. **诊断与语义分离**：严格策略可以提示，但不能改变标准 CST。
7. **正确性先于优化**：先保留大结构体和全量分析，再依据 profiling 优化。

## 3. 分层方言

### 3.1 CommonMark 0.31.2

标准层必须覆盖：

- Tabs、缩进和虚拟列；
- 反斜杠转义、entity 和 numeric character reference；
- thematic break、ATX/Setext heading；
- indented/fenced code、HTML block；
- link reference definition；
- paragraph、blank line、block quote、list/list item；
- code span、emphasis/strong；
- link、image、autolink、raw HTML；
- hard break、soft break 和 textual content。

### 3.2 GFM 层

通过显式方言配置增加：

- pipe table；
- strikethrough；
- task list；
- GFM autolink 扩展。

扩展规则不得改变关闭扩展时的 CommonMark 测试结果。

### 3.3 Pica 层

独立扩展包括：

- `$...$`、`$$...$$` 及 Pica 明确支持的其他数学定界形式；
- Mermaid；
- footnote；
- superscript/subscript；
- callout 等产品结构。

CommonMark 核心把 `$` 当普通字符。Pica 数学扩展只在完整规则成立时提升 dollar delimiter；可能形成数学结构的字面 `$` 使用 `\$` 转义，未形成结构的 dollar 保留普通文本。扩展诊断不得反向污染标准 Parser。

## 4. Lossless Lexer

### 4.1 Token 模型

第一阶段保留直接、可审计的结构：

```rust
struct LexToken {
    kind: LexTokenKind,
    span: SourceSpan, // 半开 UTF-8 byte range
}
```

要求：

- 每个 Unicode scalar value 对应一个 token；
- token 按源码顺序排列并完整覆盖输入；
- 拼接所有 span 对应的源码切片必须精确重建输入；
- token 不复制字符文本，通过 span 从 Source Buffer 取值；
- CRLF 中 CR 和 LF 各自保留；
- 非 ASCII、emoji、组合字符不能按 byte 拆散 scalar。

### 4.2 词法类别不是语法角色

Lexer 只识别候选：

```text
*       → Asterisk
$       → Dollar
`       → Backtick
[       → OpenBracket
空格     → Whitespace
换行     → Newline
```

Lexer 不寻找闭合标记，不判断 emphasis/math/link 是否成立，也不产生“未闭合公式”等诊断。Parser 另行为 token 赋予 `BlockMarker`、`Delimiter`、`MathDelimiter`、`Escape` 等语法角色。

### 4.3 Trivia 是一等信息

`Whitespace`、`LineEnding` 和 `BlankLine` 不得全部折叠成 Text。它们影响容器 continuation、paragraph 边界、delimiter 范围和扩展终止条件。

空白不是无意义噪声；它既可能属于正文，也可能决定缩进、列表内容列和块边界。

## 5. Parser

### 5.1 两阶段语法构建

Parser 在统一分析中执行：

1. 构建块容器树并确定每个叶块的行内内容范围；
2. 收集并解析引用定义；
3. 在 Paragraph、Heading 等内容节点上运行行内 Parser；
4. 解析 GFM/Pica 扩展并生成结构化诊断；
5. 输出不可变 SyntaxDocument revision。

### 5.2 块 Parser

CommonMark 块结构不是逐行正则着色。块 Parser 必须维护 open-container stack，并处理：

- container continuation；
- Tab stop 和 list content indentation；
- lazy continuation；
- paragraph interruption；
- blank line 对容器和 tight/loose list 的影响；
- link reference definition 的收集与作用域；
- fence、HTML block 和扩展块的终止条件。

典型结果：

```text
Document
  └─ List
       └─ ListItem
            └─ BlockQuote
                 └─ Paragraph
```

### 5.3 行内 Parser

行内 Parser 只在块 Parser 确定的内容范围运行，必须实现：

- delimiter-run 的 left/right flanking；
- Unicode punctuation/symbol 分类；
- 可跨 soft break 的 delimiter stack；
- emphasis/strong 的 multiple-of-three 规则；
- link/image 的括号嵌套、优先级和引用解析；
- code span 内容规范化；
- entity、autolink、raw HTML 和 hard break。

### 5.4 默认 Text，成功后提升

候选 token 初始保持普通文本/trivia。只有完整结构成立后，相关 token 才提升为语法角色。

例如未匹配的 `**` 不应留下“半个 Strong 节点”或两个红色错误；按 CommonMark 语义，它们可以只是正文。严格编辑器提示是独立分析结果。

## 6. SyntaxDocument 与 CST

### 6.1 目标组成

```text
SyntaxDocument
- source identity + analysis revision
- token stream + grammatical roles
- root block CST
- inline CST
- reference registries
- diagnostics
- source-to-node indexes
- NodeId / SourceSpan mappings
```

### 6.2 节点必须保存的信息

```text
SyntaxNode
- stable analysis-local NodeId
- kind
- full SourceSpan
- opening/closing delimiter spans（若存在）
- semantic content span
- ordered child NodeIds
- node-specific metadata
```

典型元数据：

| 节点 | 除整体 span 外必须保留 |
| --- | --- |
| Heading | level、开标记、正文范围 |
| List | ordered、start、tight/loose、item 关系 |
| Link | label children、destination、title、reference label |
| Image | alt children、destination、title |
| CodeBlock | fence、info/language、body |
| Math | inline/display、delimiter、body |
| Table | 行列、cell 范围、alignment、separator |
| RawMarkdown | 原始范围和 fallback 原因 |

NodeId 只在分析 revision 内稳定；持久文档身份使用 Block UUID，两者不得混用。

### 6.3 不为 HTML 测试裁剪信息

官方 HTML 对照只需要语义输出，而 Pica 还需要 delimiter、原始范围、空白和编辑边界。CST 必须保留这些额外信息，测试 HTML renderer 只是 SyntaxDocument 的一个测试消费者。

## 7. Native Document Adapter

### 7.1 直接映射

```text
Block CST  → BlockRecord / 子块关系 / TableData / 原生组件模型
Inline CST → InlineTextTree fragments / InlineStyle / Link / Image / Math
References → 共享 link/image/footnote registries
```

适配器禁止调用另一个 inline Markdown parser 重新分析已经理解的文本。GPUI 只消费适配后的模型和呈现 projection。

### 7.2 映射责任

Adapter 负责：

- 建立稳定 Block UUID 与父子关系；
- 生成 clean inline content 和样式；
- 保留投影所需的 delimiter/source 映射；
- 将表格 cell 内容与可序列化 TableData 关联；
- 把资源引用和 registry 分发给普通块与 table cells；
- 在无法安全表达时选择 Raw fallback。

DocumentTree 负责后续所有结构变更。Adapter 不得在构建完成后绕过 DocumentTree 修改树。

### 7.3 Raw fallback 粒度

当结构无法稳定编辑或 canonical serialize 时，选择最小的完整安全范围。复杂 list 可能需要回退整个 list root，单个危险 inline 不应无故回退整篇文档。

预检应是带上下文的 DFS，避免每个节点重复扫描整个 subtree。fallback 原因可以进入内部分析日志，但不自动成为用户可见语法错误。

## 8. 序列化与 Source Mapping

### 8.1 两种保存语义

- Source Buffer 在源码模式逐字保存。
- DocumentTree 在渲染模式生成 canonical Markdown。

Canonical 的目标是明确、稳定、语义等价，不是所有输入都 byte-identical。Raw fallback 的范围则必须按保真契约保存。

### 8.2 映射必须随序列化生成

目标接口应让 serializer 同时输出：

```text
CanonicalDocument
- markdown text
- block/inline ↔ canonical source ranges
- structural prefix/fence/indent/table mappings
- root separator mappings
```

不得让 `source_mapping.rs` 与 serializer 分别实现一套格式规则。前缀、缩进、fence、table 和 root separator 都是映射的一部分。

### 8.3 投影映射

Native Adapter/Projection 还需提供：

```text
Original source span
    ↔ canonical source range（经过原生序列化后）
    ↔ clean display range
    ↔ projected display range
```

不是每个原始字符都能在 canonical 文档中一一对应；无法一一映射时，应映射到拥有它的块/节点范围，而不是伪造精确位置。

## 9. Source Analysis Adapter

Source Analysis Adapter 将 SyntaxDocument 转为字面 source buffer 上的 overlay：

- TextRun color/style；
- token-aware hover；
- 引用和脚注目标；
- 精确 diagnostics；
- 可序列化 JSON。

它不得重建显示文本。所有 decoration 使用原始 source span；只有进入临时投影时才经过显式显示映射。

## 10. 诊断模型

目标诊断至少包含：

```text
Diagnostic
- stable code
- severity
- original UTF-8 SourceSpan
- owning SyntaxNode/Block identity
- message
- optional suggestion
```

规则：

- 诊断由最小相关块持有，避免级联满屏错误。
- 标准合法 unmatched delimiter 不自动成为标准错误。
- Pica 扩展可以提供严格 Warning/Error，但不能改变 CommonMark CST。
- Raw fallback 是保真策略，不等于 malformed syntax。
- WYSIWYG 默认显示摘要；编辑和源码状态显示映射后的精确范围。

## 11. 缓存与增量分析

### 阶段一：全量正确性

每次 source revision 全量分析，缓存完整 SyntaxDocument。绘制、滚动和 hover 只读缓存，不重新 parse。

### 阶段二：局部失效

根据编辑范围和 open-container 影响确定最小重分析范围。以下内容可能要求扩大范围：

- paragraph/list continuation；
- fence 开闭；
- link reference definition；
- footnote 或其他文档级 registry；
- 影响后续 delimiter 的 inline 变化。

### 阶段三：存储优化

有 benchmark 证据后才考虑合并连续 Text token、arena、紧凑索引和增量复用子树。所有优化继续满足 token/source 无损和官方语义回归。

## 12. 与导出的关系

编辑器产品渲染始终是：

```text
SyntaxDocument → Native Adapter → DocumentTree → Block Presentation → GPUI
```

测试语义对照是：

```text
同一份 CommonMark CST → 测试 HTML renderer → 官方 spec 对照
```

HTML/PDF/Pandoc 是独立输出后端，从保存用 Markdown 和资源上下文工作。它们可以具有不同排版方式，但不得形成与编辑器互相矛盾的语法支持策略；新增或修改语法时必须同步定义导出行为。

Pandoc 只承担额外格式转换，不进入统一语法前端或 GPUI 核心依赖。

## 13. 最终测试矩阵

### Lexer

- 任意输入按 span 精确重建；
- Unicode scalar、emoji、组合字符、CRLF、Tab、空白行；
- 空文件、无最终换行和非法候选标记。

### CommonMark/GFM/Pica

- CommonMark 官方 652 个案例；
- 每个 GFM/Pica 扩展的独立正反向案例；
- 扩展开关不改变标准语义；
- 未匹配 delimiter 的合法文本行为。

### Native Document

- CST 直接生成块和行内属性，无二次 inline parse；
- UUID 唯一、父子链接一致、DFS 可达；
- table cells 与 TableData 同步；
- registry 在普通块和 cell 中一致；
- fallback 不丢源码且范围最小。

### Canonical 与坐标

- Native → serialize → reparse 无未解释的实质语义差异；
- prefix、indent、fence、table、separator 映射正确；
- 中文、IME、跨块 selection 和 undo/redo 使用正确坐标；
- projected range 不与 original/canonical range 混用。

### 呈现与诊断

- 一个 malformed block 不级联污染兄弟块；
- Raw fallback 和合法文本无伪诊断；
- 摘要在 WYSIWYG 克制显示，编辑/source 模式范围准确；
- 投影和 disclosure 不 dirty 文档，只使对应视觉行失效。

### 性能

- repaint、滚动和 hover 不重复全文 parse；
- 大文档无需全文挂载即可建立滚动几何；
- 引用变化和容器边界变化的局部失效经过正确性测试；
- 优化前后运行同一完整测试矩阵。

## 14. 完成标准

统一语法前端只有在以下条件同时成立时才视为完成：

> **生产 Native Document、源码高亮、块级诊断和编辑映射都由同一 SyntaxDocument 驱动；CommonMark/GFM/Pica 语义明确，Raw fallback 保真，canonical round trip 和真实编辑交互全部通过。**

仅实现 Lexer、仅通过 CommonMark 652 例、仅完成 Native Adapter 或仅让 GPUI 显示出内容，都不等于这套架构完成。

## 附录：当前实施位置（非目标设计）

当前已有 lossless lexer、CommonMark 0.31.2 CST、官方 652/652 测试语义基线和可生成原生块森林的 Native Adapter。Native Adapter 仍限于测试内部；生产导入、高亮和诊断尚在迁移过程中。

当前 canonical 基线的 622 个 byte-identical 案例、30 个最终换行差异和 shadow 结构一致数量只用于定位实现差异，不是目标完成度评分。实际迁移工作必须按第 13 节的生产编辑矩阵验收，而不是继续堆叠孤立 parser 功能。
