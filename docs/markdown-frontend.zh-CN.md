# Pica Markdown 统一增量语法前端技术设计

> 文档性质：最终目标设计（`pica-markdown` 纯 Rust Crate 规范）。
> 首要标准：CommonMark 0.31.2，显式分层 GFM 与 Pica 扩展。
> 核心消费者：`pica-editor`（`ViewportProjection` / `DisplayMap` 与结构化命令）、`pica-export`、诊断与 QuickFix 引擎、工作区索引与 `pica` CLI 语义工具。

---

## 1. 为什么需要统一增量语法前端

Markdown 在 Pica 中同时服务于：

- WYSIWYG 实时投影（隐藏/显露定界符、容器盒模型、2D 表格单元格绑定、内联公式与图片）；
- 源码模式精确高亮、行内悬停与定义跳转；
- 结构化编辑命令（Enter 续写、Tab 缩进、自动配对、表格行列重写、快捷键包裹）；
- 三层诊断分析与一键 QuickFix；
- 经由 Pandoc JSON AST 驱动全格式统一导出（HTML / PDF / DOCX / EPUB / LaTeX 等）。

如果以上路径各自扫描字符串或接入不同解析器，必然产生语法分叉、重复维护和性能雪崩。因此 `pica-markdown` 必须作为 **独立、零 UI 框架依赖、零 IO 依赖的纯 Rust 增量前端**，产出唯一的无损 Green/Red CST 与分析视图。

---

## 2. 设计原则

1. **唯一事实来源**：全系统只有 `pica-markdown` 判定 Markdown 语义；下游（UI 投影、编辑命令、导出）只消费 CST，不得重新扫描猜测语法。
2. **Span 无损可恢复**：叶子 token 完整覆盖输入全文，拼接所有叶子区间必须逐字节还原原始源码（含 CRLF、Tab、空白与未闭合标记）。
3. **Green/Red 分离**：底层 Green Tree 不可变、只存相对字节长度并通过 `Arc` 结构共享；Red Tree 按需构造父指针与绝对 `BufferOffset`，天然支持 `O(1)` 增量复用。
4. **增量与全量 100% 同构**：增量重解析产出的 CST、引用表与诊断，必须与对修改后全文重新解析的结果完全一致。
5. **标准优先、方言正交**：CommonMark 0.31.2 为严格基线；GFM 与 Pica 扩展通过 `DialectFlags` 显式开关，关闭扩展时不得改变任何 CommonMark 官方案例语义。
6. **诊断与语义分离**：严格诊断与 QuickFix 是挂在不可变 CST 之上的纯查询通道，绝不为迁就提示或防报错而篡改标准语法树。

---

## 3. 分层方言配置（`DialectFlags`）

```rust
pub struct DialectFlags {
    // GFM 层
    pub tables: bool,
    pub strikethrough: bool,
    pub task_lists: bool,
    pub gfm_autolinks: bool,
    // Pica 层
    pub frontmatter: bool,           // 文档首行 YAML (---) / TOML (+++) 元数据块
    pub math: bool,                  // $...$, $$...$$, \(...\), \[...\]
    pub mermaid: bool,               // ```mermaid 围栏语义识别
    pub footnotes: bool,             // [^id] 与 [^id]: ...
    pub callouts: bool,              // > [!NOTE|TIP|IMPORTANT|WARNING|CAUTION]
    pub superscript_subscript: bool, // ^...^ 与 ~...~
    pub highlight: bool,             // ==高亮==
    pub glossary: bool,              // *[术语]: 释义（配合 GlossaryIndex 与词库）
    pub safe_inline_html: bool,      // 语义内联 HTML 标签识别
    // 独立开关，不属于任何层
    pub cjk_friendly_emphasis: bool, // CJK 友好的强调 flanking 修订（见 §3.4）
}
```

### 3.4 CJK 友好的强调 flanking（独立开关，Pica 默认开启）

`cjk_friendly_emphasis` 实现 [markdown-cjk-friendly](https://github.com/tats-u/markdown-cjk-friendly)（CommonMark issue #650）对 CommonMark §6.2 flanking 规则的修订，只影响 `*`、`_` 与作为 GFM 删除线的 `~`/`~~` 的开闭判定：

- 字符分类在 CommonMark 已有的 Unicode 空白/标点之上增加四类：CJK 字符（East Asian Width 为 `W`/`F`/`H` 且无默认 emoji 呈现，或 Script = Hangul）、CJK 标点、非 CJK 标点、变体选择符（表意变体选择符 U+E0100–U+E01EF、非 emoji 通用变体选择符 U+FE00–U+FE0E、CJK 歧义标点序列）。
- 左 flanking 修订为“后面不是空白，且（后面不是非 CJK 标点，或前面是空白/非 CJK 标点序列/CJK 序列/表意变体选择符）”；右 flanking 的前置条件使用“非 CJK 标点序列”，后置例外只允许空白、非 CJK 标点字符或 CJK 字符，**不单独把表意变体选择符算作 CJK 字符**。`_` 的词内限制改用“Unicode 标点序列”。
- CJK 码位表由 `crates/pica-markdown/tools/gen_cjk.py` 从 Unicode 18.0.0 数据生成（`src/inline/cjk_table.rs`），不手改。
- Pica 扩展 `^` 与单波浪 `~...~` 下标不在修订范围内，始终保持严格规则；GFM 模式下未启用下标的单 `~` 仍是删除线。

它是**独立开关**，不随 GFM 层自动开启：`commonmark()` 与 `gfm()` 保持严格 CommonMark flanking，`pica()` 和 `WorkspaceConfig::default()` 默认开启。它会改变合法 CommonMark 文档的读法（例如 `这是**内容（括号）**后面`），因此调用方仍可通过 `WorkspaceConfig.dialect` 按工作区显式覆盖或关闭。开启后：

- 官方 652 个 CommonMark 案例渲染结果与关闭时逐字节一致（语料不含 CJK/假名/谚文/变体选择符）。
- 增量等价成立：flanking 只在行内解析时重算。
- `tests/cjk_friendly/` 固化了参考实现（markdown-it / micromark）的快照，`tests/cjk_friendly.rs` 逐字节比对。

开关关闭时，诊断层用同一条修订规则找出“作者写了但渲染不出来”的强调分隔符，见 §8.2 的 `VMD006`。

### 3.1 CommonMark 0.31.2 基线
完整覆盖：Tab 与 4 列虚拟缩进、反斜杠转义、HTML 实体与数字字符引用、Thematic Break、ATX/Setext Heading、Indented/Fenced Code Block、HTML Block（全部 7 类规则）、Link Reference Definition、Paragraph、Blank Line、BlockQuote、Tight/Loose List 与 ListItem、Lazy Continuation、Code Span、Emphasis/Strong（完整 Unicode flanking 与 3 的倍数规则）、Link/Image 优先级与括号嵌套、Autolink、Raw HTML、Hard/Soft Break。

### 3.2 GFM 层
在块容器栈与行内栈中作为一等规则扩展：Pipe Table（严格遵循 GFM §4.10：块级阶段先按未转义 `|` 切分单元格，并将单元格内的 `\|`（包括行内代码中）解转义为字面 `|` 后再执行行内解析）、Task List（`[ ]`/`[x]`/`[X]`）、Strikethrough（`~`/`~~`）、GFM Autolink 扩展。

### 3.3 Pica 层
- **Frontmatter**：仅在文档起始位置（偏移 `0`，允许跳过 UTF-8 BOM）匹配独占一行的 `---`（YAML）或 `+++`（TOML）作为开围栏并向后匹配同符闭合行，防止元数据被误判为 Setext H2 标题或分割线；关闭扩展时按严格 CommonMark 规则解析。
- **数学公式**：CommonMark 模式下 `$` 为普通文本；开启 `math` 后支持块级 `$$...$$` 与行内 `$...$`（以及可选 `\(...\)`）；字面美元符支持 `\$` 转义，未闭合 `$` 在标准语义上保留普通文本并由诊断层给出温和提示。
- **Callout**：在 `BlockQuote` 首段首行识别 `[!TYPE]` 标记并提升为 `CalloutHeader` 子节点（不破坏外层引用结构，关闭扩展时退回普通引用）。
- **脚注**：识别顶层/引用内 `[^id]:` 块级定义与行内 `[^id]` 引用，纳入文档级 `ReferenceIndex` 统一编号。
- **Mermaid**：在 `FencedCodeBlock` 的 `InfoString` 为 `mermaid` 时标注语义角色，保留完整围栏与代码体。
- **上下标**：仅在明确闭合且无歧义时提升 `^...^` 与单波浪 `~...~`（不与 GFM `~~` 删除线冲突）。

---

## 4. Span-based Lossless Lexer

词法阶段采用**合并连续同质文本的 Span Lexer**：

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenKind {
    // Trivia（一等公民，不折叠丢弃）
    Whitespace,        // 连续空格/Tab/Unicode 空白
    LineEnding,        // "\n" | "\r\n" | "\r"
    // 普通正文（合并连续非特殊字符为一个 Span）
    Text,
    // 语法候选符（连续同类标记按需保留或按段切分）
    Backslash,         // "\"
    HashRun,           // "#", "##", ...
    AsteriskRun,       // "*", "**", ...
    UnderscoreRun,     // "_", "__", ...
    BacktickRun,       // "`", "``", "```", ...
    TildeRun,          // "~", "~~", "~~~", ...
    DollarRun,         // "$", "$$", ...
    Caret,             // "^"
    GreaterThan,       // ">"
    LessThan,          // "<"
    OpenBracket,       // "["
    CloseBracket,      // "]"
    OpenParen,         // "("
    CloseParen,        // ")"
    Bang,              // "!"
    Pipe,              // "|"
    HyphenRun,         // "-", "---", ...
    EqualsRun,         // "=", "===", ...
    Plus,              // "+"
    Period,            // "."
    Colon,             // ":"
    Quote,             // '"' | '\''
    Ampersand,         // "&"
    Semicolon,         // ";"
    OtherPunct,        // 其他单个/连续标点（供 flanking 分类）
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GreenToken {
    pub kind: TokenKind,
    pub len: u32,      // UTF-8 字节长度，无绝对偏移
}
```

**关键不变量**：

1. 词法分析器不复制文本字符串，仅记录 `kind` 与 `len`（8 字节/Token）；
2. 任意切分不得拆散 UTF-8 多字节字符或 Unicode scalar；
3. CRLF 作为单个 `LineEnding` token（`len = 2`）完整保留；
4. 词法层不猜测语法闭合关系，不产生任何诊断。

---

## 5. 两阶段增量 Parser

Parser 严格分为 **同步增量块级阶段**、**轻量文档级引用汇总** 与 **按需懒加载行内阶段**。

### 5.1 块级阶段：Open-Container Stack + 增量复用

块解析器严格按 **CommonMark Appendix A 的 Open-Container Stack** 逐行推进，避免深层嵌套导致的重复扫描：

1. 匹配当前活跃容器栈（`Document → BlockQuote → List → ListItem → ...`）的延续前缀，记录每行容器前缀对应的 `ContainerPrefix` token（保留 Tab 虚拟列消耗）；
2. 检查剩余部分是否开启新容器、新叶块（ATX/Setext Heading、Fenced/Indented Code、Math Block、HTML Block、Thematic Break、Pipe Table、Link/Footnote Definition），或延续当前 Paragraph（含 Lazy Continuation）；
3. 收集每行所属的完整 Trivia（行首缩进、行尾空白、换行符），确保每个字节精确归属唯一叶节点。

**增量重解析算法（保证与全量解析 100% 同构）**：

当 `Rope` 在字节区间 `[edit_start, edit_end)` 发生替换（净长度变化 `delta`）时：

1. **前缀复用**：在旧树的顶层子节点中定位覆盖 `edit_start` 的顶层块索引 `k`，向前退 1 个非空顶层块（`start_idx = prev_nonblank(k)`，用于覆盖 Setext 下划线影响前一段、空白行影响前一个列表 Tight/Loose 或列表合并等回溯场景）。`0..start_idx` 的顶层 `Arc<GreenNode>` **直接 `O(1)` 复用**。
2. **局部重扫与同步停止**：从 `start_idx` 的起始字节运行块解析器：
   - 每当解析完一个顶层块且**活跃容器栈回到仅剩 `Document`**，检查当前新流位置 `pos` 是否对齐旧树中某尚未处理的顶层块起点（`old_start + delta == pos`），且不处于会影响前一块的续行条件（例如紧跟 Setext 下划线或同类列表项）；
   - 一旦满足干净同步条件，立即**停止重扫**，通过持久 `SumTree` 拼接旧树剩余全部顶层 `Arc<GreenNode>`；每个未触及子树仍为 `O(1)` 复用，顶层索引 splice 总计为 `O(log N + M)`，不重建全量扁平数组。
3. **非局部场景自然兜底**：如果用户删掉了闭合围栏导致未闭合 ```` ``` ```` 吞并后文，容器栈内仍存在开放的 `FencedCodeBlock`，不会误触发提前同步，自然向后扫描直至闭合或 EOF——**永远保证与全量解析 100% 一致**。

### 5.2 引用索引与 Heading Slug（`ReferenceIndex`）

- 每个顶层 `GreenBlock` 在构建时附带极小的块摘要（本块内含有的 Link Reference Definitions、Footnote Definitions 与顶层 Heading 信息；大多数块为空）。
- 顶层块树组装完成后，合并各块摘要构建文档级 `ReferenceIndex`（Link label 按 Unicode case-fold + 空白折叠归一化，遵循 CommonMark 先定义优先规则；Footnote 定义按首次出现顺序分配序号）与零拷贝 `Outline`（Heading Slug 遵循统一规则：Unicode 小写、保留 CJK、空白转 `-`、同文档重名递增 `-1`/`-2`，确保大纲、文内 `#anchor`、MCP `section_slug` 与 Pandoc 导出锚点完全一致）。
- 仅当合并后的 `ReferenceIndex` 内容实质变化时递增 `reference_epoch: u64`。

### 5.3 行内阶段：按 Green 身份与精确引用快照懒计算

- 块解析阶段只为 `Paragraph`、`Heading`、`TableCell` 收集其内容 token 切片，**不急切解析整篇文档的行内语法**。
- 当渲染视口、编辑命令、诊断或导出需要某块的行内 CST 时，以 `Arc<GreenNode>` 身份查 byte-weighted LRU，并精确比较该项记录的引用快照；超过常规 byte budget 的结果只占一个全局 oversized 槽位，任何新超大值都会替换旧值，既允许同一不可变块的重复消费者命中，又不按编辑代际累积。未命中或引用值变化时运行完整 CommonMark/GFM/Pica 行内解析器（Unicode punctuation/symbol flanking、跨软换行 delimiter stack、3 的倍数规则、括号嵌套与引用解析、Code Span、Inline Math、Footnote Ref、HTML Entity）。
- 解析同时记录成功和失败的 link/footnote label 查找。快照直接保存有效 `LinkDefinition` 与脚注编号，不使用可能发生碰撞的哈希值作为正确性依据；无依赖块的空快照跨 `reference_epoch` 始终有效，未相关 label 的变化不得使其失效。DisplayMap 合并块内各行内快照，仅在对应快照失配时重算该块。
- 缓存预算按保守 heap-byte 权重限界，不能只用条数限制让少量巨大块绕过上限。entry 仍保留 key 的 `Arc` 并做指针一致性校验，防止地址复用假命中。
- **两套投影 API 的边界**（2026-12-01 `b233bcc` 起）：
  - `ViewportProjection`（`pica-editor::display_map::viewport`）是**按需**的：构造时不访问任何块，只在 `FoldSource::fold_at` / `folds_in` 查询到某个顶层块时才对该块调用 `block_candidates` → `inline_with_snapshot`。缓存为 LRU 128 块 / 2 MiB，外加一个超大块槽位。**桌面正文、大纲与文件夹预览都走这条 API**，它满足本节“只为被查询的块运行行内解析”。
  - `DisplayMap::build`（`pica-editor::display_map`）是**急切**的：对每个顶层块投影，10 MiB 语料会解析全部 365,782 个行内节点。它只作为测试、基准与内存基线的**参照实现**存在（`ViewportProjection` 的单元测试用它校验逐偏移等价），**没有生产调用方**；用它测得的数字不代表用户路径。
- **收益**：打开 10 MB 文件几乎瞬间完成块级骨架、大纲和滚动范围建立，只为屏幕可见的几十个块运行行内解析；普通打字只重算 1 个段落，新增无关引用定义不再清空整篇行内与投影缓存。

---

## 6. Green/Red CST 数据模型

### 6.1 Green Tree（不可变、可共享、无绝对偏移）

```rust
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GreenNode {
    pub kind: SyntaxKind,
    pub text_len: u32,
    pub flags: NodeFlags,          // 例如 MISSING_CLOSE, HAS_REFERENCES, TIGHT_LIST
    children: Children,           // 普通子节点、压缩记录或文档块索引
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GreenChild {
    Node(Arc<GreenNode>),
    Token(GreenToken),
}
```

`Document` 根和增量解析共用一份持久块索引，摘要保存字节长度、块数和首个换行 token 的相对位置。滚动估算、按字节定位和查找块类型直接读索引。需要借用子节点切片的调用可按需物化兼容数组。

大文档解析到一个顶层块结束时，可以把该块的后代写成连续的无损记录。顶层节点保留原有类型、标志和字节长度，文档级引用继续由块摘要合并。点查和可见块展开记录并共享有字节和条数上限的缓存。全文遍历按块临时展开。过大的单块保留普通结构，以便在现有分组布局中直接定位。增量解析保留未触及块的身份，比较与哈希按相同的语法结构计算。

### 6.2 Red Tree（轻量视图、按需计算绝对 `BufferOffset`）

```rust
#[derive(Clone, Debug)]
pub struct RedNode {
    green: Arc<GreenNode>,
    parent: Option<Arc<RedNode>>,
    offset: BufferOffset,          // 节点在 Rope 中的绝对起始字节
}
```

- `RedNode` 仅在遍历/查询时按需构造，提供 `range() -> Range<BufferOffset>`、`parent()`、`children()`、`token_at_offset(BufferOffset)`、`ancestors()` 等标准树导航 API。
- 因为每个节点由其真实的 `GreenToken` 与子 `GreenNode` 组成，**所有语法角色（定界符、前缀、正文、属性、Trivia）天然具备精确的 `BufferOffset` 范围**。

### 6.3 核心 CST 节点结构规范

| `SyntaxKind` | 必须保留的子节点/定界符结构 | 关键消费方 |
| --- | --- | --- |
| `Frontmatter` | `OpenFence`（`---`/`+++`）、格式标记（YAML/TOML）、`Body`、可选 `CloseFence`（缺失置 `MISSING_CLOSE`） | 元数据折叠卡片、导出头部、`VMD005` |
| `Heading` | `HeadingMarker`（ATX `#` 或 Setext 下划线）、`Whitespace`、`InlineContent`、可选尾 `HeadingMarker` | WYSIWYG 隐藏 `#`、零拷贝大纲、标题降级命令 |
| `BlockQuote` / `Callout` | 每行 `QuoteMarker`（`> `）、可选 `CalloutHeader`（`[!TYPE]` + 标题）、内部块子节点 | 嵌套竖条盒模型、Callout 卡片、Enter 续写 |
| `List` / `ListItem` | `ListMarker`（`-`/`*`/`+`/`1.`/`1)`）、可选 `TaskCheckbox`（`[ ]`/`[x]`）、`tight` 标记、子块 | 保留原始标号/起始数、复选框 1 字节翻转、Tab 缩进 |
| `FencedCodeBlock` | `OpenFence`、`InfoString`（含语言）、`CodeBody`、可选 `CloseFence`（缺失置 `MISSING_CLOSE`） | Tree-sitter 高亮、自动配对、Mermaid、`VMD001` |
| `MathBlock` | `OpenMathFence`（`$$`）、`MathBody`、可选 `CloseMathFence`（缺失置 `MISSING_CLOSE`） | `ratex-svg` 渲染、`VMD002`、`VMD201` |
| `Table` | `TableHeaderRow`、`TableDelimiterRow`（列对齐）、`TableBodyRow*`；每行含 `Pipe` 与 `TableCell`（遵循 GFM §4.10 转义规则） | 2D 表格 Island（单元格直绑 `BufferOffset`）、`VMD104` |
| `HtmlBlock` / `InlineHtml` | 原始标签与属性区间、白名单语义安全分类标记 | 安全原生渲染、安全导出、`VMD204` |
| `Link` / `Image` | `OpenBracket`、`Label/Alt`（可含嵌套行内节点）、`CloseBracket`、`Destination`、`Title`、`RefLabel` | 折叠 URL、Popover 编辑、`VMD101`、图片加载 |
| `Emphasis` / `Strong` / `Strikethrough` / `CodeSpan` | `OpenDelim`、`InlineContent`、`CloseDelim` | 光标触碰显露定界符、格式化快捷键剥离 |
| `InlineMath` | `OpenMathDelim`（`$`/`\(`）、`MathBody`、`CloseMathDelim` | 内联原子盒 SVG 渲染、`VMD201` |
| `FootnoteDefinition` / `FootnoteRef` | `FootnoteMarker`、`FootnoteId`、定义内容块 | `ReferenceIndex` 编号、双向跳转、`VMD102` |
| `LinkReferenceDefinition` | `RefLabel`、`Colon`、`Destination`、可选 `Title` | `ReferenceIndex`、源码保真、重复定义检查 `VMD103` |

---

### 6.4 媒体 embed 不是新语法

音频/视频 embed 复用标准 `Image` 节点：`![说明](路径)` 是 embed，`[说明](路径)` 仍是普通链接。CST、方言标志和 lexer 都不变；island 种类（图片/音频/视频）由宿主对目标文件做内容探测得到，不由扩展名或 MIME 声明决定，因此不属于 `pica-markdown` 的职责（见 [媒体资源规范](media-resources.zh-CN.md) 与 [系统架构设计 §6](architecture.zh-CN.md)）。目标内容与 embed 冲突时由 `pica-workspace` 的后台资源分析给出 `VMD203`（`issue = media_mismatch`），Live 投影降级为普通链接投影。其他 Markdown 工具会把 embed 当作图片显示（通常是裂图或 alt 文本），这一静态降级属于有意保持的标准 Markdown 兼容行为。

## 7. 下游消费模型（零二次解析）

1. **`DisplayMap` 投影（`pica-editor`）**：
   - `LiveWysiwyg` 遍历视口内顶层 `RedNode`：折叠 `OpenDelim`/`CloseDelim`/`QuoteMarker`/`ListMarker`/`HeadingMarker` 等 token 区间，对内容区间附着样式，对 `Table`/`MathBlock`/`Mermaid`/`StandaloneImage` 发射 Block Widget，对 `InlineMath`/`InlineImage`/`FootnoteRef` 发射 Inline Replacement。
   - `RawSource` 遍历视口内 `RedNode` 的 token，直接按 `SyntaxKind` 映射主题色 `TextRun`，零折叠。
2. **结构化编辑命令（`pica-editor`）**：
   - 查询 `red_root.token_at_offset(caret)` 与祖先链，直接读取父容器每行需要延续的真实前缀字符串、列表起始序号、当前是否在代码块/公式块/表格内，生成最小 `Transaction`。
3. **统一 Pandoc 导出（`pica-export`）**：
   - 直接遍历同一份 CST + `ReferenceIndex` 输出 **Pandoc JSON AST**（经 stdin 传给 `pandoc --from=json` 生成 HTML / PDF / DOCX / EPUB / ODT / RTF / LaTeX / Typst 等全部导出格式）；
   - 不得引入额外 Markdown 解析器或基于正则的 Markdown 字符串预处理；Pandoc 仅负责目标格式渲染，不执行 Markdown 解析。

---

## 8. 诊断分析引擎与 QuickFix 契约

### 8.1 数据模型

```rust
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    pub code: DiagnosticCode,              // 稳定机器可读编码，如 "VMD001"
    pub severity: DiagnosticSeverity,      // Error | Warning | Info
    pub span: Range<BufferOffset>,         // 真实 Rope 字节区间
    pub owning_block: Range<BufferOffset>, // 归属顶层块，用于 WYSIWYG 摘要聚类
    pub args: Vec<(String, String)>,       // 结构化模板参数，供 UI/CLI 按 i18n 渲染
    pub fallback_message: String,          // 英文默认回退描述（无语言包时使用）
    pub fixes: Vec<CodeAction>,            // 可直接执行的纯数据修复方案
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CodeAction {
    pub kind: CodeActionKind,              // 稳定操作键，供 UI 按 i18n 渲染标题
    pub fallback_title: String,
    pub is_preferred: bool,
    pub edits: Vec<TextEdit>,              // 精确 BufferOffset 替换，提交即 Transaction
}
```

### 8.2 诊断码与缓存策略

| 分层 | 编码 | 检测目标 | 缓存与失效策略 |
| --- | --- | --- | --- |
| 结构/定界符 | `VMD001` | 未闭合 `FencedCodeBlock`（`MISSING_CLOSE`） | 按 `Arc<GreenBlock>` 缓存 |
| 结构/定界符 | `VMD002` | 未闭合 `MathBlock`（`MISSING_CLOSE`） | 按 `Arc<GreenBlock>` 缓存 |
| 结构/定界符 | `VMD003` | resolved inline CST 中未匹配的 `BacktickRun`（严格诊断） | `(Green 身份, reference_epoch, 换行上下文)` |
| 结构/定界符 | `VMD004` | resolved inline CST 中未匹配的 `DollarRun`（排除货币模式） | `(Green 身份, reference_epoch, 换行上下文)` |
| 结构/定界符 | `VMD005` | 文档首行未闭合 `Frontmatter`（`MISSING_CLOSE`） | 按 `Arc<GreenBlock>` 缓存 |
| 结构/定界符 | `VMD006` | 强调分隔符 run 旁是 CJK 文本，严格 CommonMark 的 flanking 规则使它保持字面，作者写的强调不渲染（`cjk_friendly_emphasis` 关闭时） | 按 `(Green 身份, reference_epoch, 换行上下文)` |
| 文档级语义 | `VMD101` | 悬空引用链接/图片 `[label][missing]` | 按 `(Arc<GreenBlock>, reference_epoch)` 缓存 |
| 文档级语义 | `VMD102` | 未定义或未使用的脚注引用/定义 | 按 `reference_epoch` 缓存 |
| 文档级语义 | `VMD103` | 重复定义的引用/脚注 ID（被前者遮蔽） | 按 `reference_epoch` 缓存 |
| 块内结构 | `VMD104` | Pipe Table 某行单元格列数与表头不一致 | 按 `Arc<GreenBlock>` 缓存 |
| 嵌入式领域 | `VMD201` | LaTeX 语法错误（workspace 调用 `ratex-parser`） | `AnalysisSnapshot` 后台按 revision 计算 |
| 嵌入式领域 | `VMD202` | Mermaid 语法错误（workspace 子语言适配） | `AnalysisSnapshot` 后台按 revision 计算 |
| 资源/安全 | `VMD203` | 本地相对图片/链接目标不存在，或 `![]()` embed 的内容既非图片也非音视频（`media_mismatch`） | 后台异步校验，按文档版本回写 |
| 资源/安全 | `VMD204` | 不安全 HTML 标签/属性被安全过滤 | 按 `Arc<GreenBlock>` 缓存 |

所有块缓存命中都必须 rebase 诊断、owning block、QuickFix edits 与引用事实；首个换行风格是键的一部分，因为未闭合块 QuickFix 依赖文档换行。同一根另有完整结果缓存。`VMD003`/`VMD004` 的唯一修复是在未匹配 run 前插入 `\`，执行后对应诊断应消失。

`VMD006` 只在 `cjk_friendly_emphasis` 关闭时发射，开启后没有可报告的东西。它在**整个 `InlineContent` 的虚拟文本**上判定 flanking（与行内解析器判定所用的文本相同），把每个 run 的严格 flanking 与修订后 flanking 对比：只有当 run 直接邻接 CJK 字符、CJK 标点序列或表意变体选择符，修订后能开/闭而严格规则不能，且该 run 正是某条修订后强调在文档中读不出来的原因（它拦住了开或闭），才发射诊断。纯粹由“非 CJK 标点 + 通用变体选择符”造成的 `_` 差异不冒充 CJK 问题。已经正常工作的强调、在两种读法下都保持字面的 run（`_` 夹在两个 CJK 字母之间）、`~`/`^`、代码块与行内代码都不报告。

`VMD006` 的修复是 `PadEmphasisDelimiter`（首选）：在挡住强调的那一侧插入一个空格——不能闭合的 run 后面加，不能打开的 run 前面加。空格是否够**由验证决定而非预测**：先用文档自身的方言重新解析带空格的虚拟文本，把行内节点范围映射回原文本，要求（1）这个 run 拦住的每条强调都解析出来并把它用作分隔符，（2）不产生修订后读法里没有的节点，（3）除强调外不改变任何节点，（4）不丢失文档原本就按修订读法解析出的强调。行内验证通过后，再取诊断所属实际源码的**验证跨度**插入同一组空格：跨度沿用增量重解析的回退规则，从最近的 clean 顶层块开始，到诊断所属顶层块结束，因此引用定义抽取后留下的段落仍保留此前的开放段落上下文，不会把 `2.` 误当成新文档里的列表起点。所有容器前缀、标题标记、Tab、缩进与 CRLF 均保持原样；非零起点还保留“不在文档开头”的语法状态，后续位置的 U+FEFF 不会被误当作 BOM，frontmatter 规则也不会被错误启用。用同一个块解析器重新解析这个跨度，并把修复后的块节点范围映射回原文本（零宽节点如空表格单元格按边界映射），要求节点种类、结构标志与范围完全一致。不能改成去掉前缀的虚拟文本：例如 `<div*（x*` 在 `*` 前补空格会变成 HTML 块，必须拒绝；引用延续行里的 Tab 列位置也必须按实际 `> ` 前缀计算，而 `# <div*（x*` 的合法修复必须保留 ATX 标题。候选依次为：该 run 自己的空格；它与共享同一条强调的 run 的空格；内容里所有被报告 run 的空格。候选总是触及诊断所指的那个 run，所以执行后该诊断必然消失；被别的 run 拦住的强调保留它自己的诊断。三个候选都不通过时不附修复，而不是给出让文档读得更糟的编辑。单个 `InlineContent` 的逐 run 行内验证有 1 MiB 字节预算（`VERIFY_BUDGET`），超出后仍尝试一次联合候选；联合读法的全局兼容性只计算一次，各诊断仅检查自己的分隔符对。完整块验证另有一个顶层块内所有 `InlineContent` 共享的 16 MiB 源码字节预算（`BLOCK_VERIFY_BUDGET`）；最近 clean 块在顶层前向诊断遍历中依次记录，不为每个候选回扫非 clean 前缀，预算在收集或遍历原块节点、重解析之前扣除，避免大列表逐项重解析或超预算基线遍历形成二次方开销；无法完成任一必要验证的候选不附修复。为防止每条诊断复制整段编辑向量，一个动作最多携带 **64 个插入点**，更长的联合候选不附修复。`VMD201`–`VMD203` 由宿主在不可变快照上计算，不向核心前端引入 I/O 或第二套 Markdown parser，也不提供不安全的通用 QuickFix。当前核心实测指标与预算见 [核心契约与性能基线](core-contract.zh-CN.md) 与 [全链路内存基线与优化记录](memory-baseline.zh-CN.md)。

### 8.3 未闭合围栏/公式块的防级联组合策略

1. **输入期预防（Command Layer）**：在非代码/公式块内，行首（含继承的引用/列表容器前缀）输入 ```` ```[lang] ````、`~~~[lang]` 或 `$$` 后按 `Enter`，若下方同容器内无孤立匹配闭合围栏，则自动成对插入闭合围栏并将光标置中；刚生成的空围栏内按 `Backspace` 自动联动清理空闭合行。
2. **损坏态规范分析（Parser + Diagnostics）**：若闭合围栏缺失，Parser 严格按 CommonMark/Pica 规范解析到容器尾或 EOF，绝不私造半闭合规则；诊断层仅对开围栏发射 **1 条** `VMD001`/`VMD002`（绝不对后续行级联报错），同时附带三类 `CodeAction`：
   - **主推荐**：在首个合理断点（紧邻内容后的空行或疑似新块头前）插入带同级容器前缀的闭合围栏；
   - **保底**：在当前容器/文档末尾插入闭合围栏；
   - **取消围栏**：转义或移除开围栏以瞬间恢复后文结构。

---

## 9. 增量失效矩阵

| 编辑类型 | 块级重扫范围 | `reference_epoch` | 行内重算范围 | 诊断重算范围 |
| --- | --- | --- | --- | --- |
| 普通段落内增删文字 | 仅当前顶层块（含前 1 块校验） | 不变 | 仅当前块（若可见） | 仅当前块 |
| 修改文档首行 Frontmatter | 文档首块至闭合行或同步点 | 若吞入/释放定义则变 | 仅受影响块 | 首块（含 `VMD005`） |
| 输入/删除 Setext 下划线或空行 | 前 1 块至同步点 | 仅在跨越定义时变 | 受影响 1–2 块 | 受影响 1–2 块 |
| 增删/修改 `[ref]: url` 或 `[^id]:` | 当前定义块 | **递增 +1** | 视口内含引用块懒重算 | 仅文档级引用诊断重算 |
| 删除闭合代码围栏 ```` ``` ```` | 从开围栏至下次闭合/EOF | 若吞入定义则变 | 吞入块转为代码体（免行内解析） | 仅开围栏 1 条 `VMD001` |
| 表格单元格编辑 | 仅当前 `Table` 块 | 不变 | 仅被改单元格（若可见） | 仅当前 `Table` 块 |

---

## 10. 验收测试矩阵

1. **无损重建测试**：对所有规范样例、边界输入（空文件、无尾换行、混合 CRLF/LF、Tab 缩进、中文/Emoji/组合字符、畸形语法）验证 CST 所有叶子 token 长度与原文拼接 100% 字节一致。
2. **标准与扩展一致性**：
   - 关闭扩展时通过 CommonMark 0.31.2 全部 **652/652** 官方案例（通过测试 HTML 渲染器对照）；
   - 每个 GFM 与 Pica 扩展具备独立正反向用例，且开关扩展互不污染。
3. **增量同构 Property Fuzzing（核心门禁）**：
   - 使用随机编辑序列（单字符插入、跨块删除、插入/删除 ```` ``` ```` 与 `$$`、修改引用定义、混合换行、随机 Unicode）对文档持续变更；
   - **每一步都断言**：`incremental_parse(prev_tree, edit) == full_parse(new_rope)`（Green Tree 结构、`ReferenceIndex` 与 `DiagnosticSet` 逐字段全等）。
4. **诊断与 QuickFix 回归**：
   - 验证 `VMD001–VMD204` 精准命中与合法文本零误报（如 `$100`、未匹配 `*`）；
   - 验证执行每条 `CodeAction` 后，对应诊断消除且未引入新错误。
5. **性能基准（Benchmark）**：
   - 10 MB Markdown 全量块解析、单键增量编辑延迟（目标 < 1 ms）、Token/Green Tree 内存占用（目标 ≤ 4 B/char）。
