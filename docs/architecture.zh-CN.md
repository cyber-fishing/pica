# Pica 系统架构

本文说明编辑器当前的运行时所有权、文档生命周期、呈现与测量、坐标体系、诊断及导出边界。CommonMark 的专门迁移路线见 [Markdown 前端路线](markdown-frontend.zh-CN.md)。

## 1. 总体结构

Pica 是单一 Rust binary crate，使用 GPUI 原生绘制编辑器，不以 Electron、Tauri 或 WebView 作为编辑核心。

```text
Markdown 文件
   │
   ├─ 渲染模式导入：editor/document.rs（当前生产路径）
   │       └─ BlockRecord + InlineTextTree
   │               └─ DocumentTree（结构唯一所有者）
   │                       └─ GPUI Block entities
   │                              ├─ 普通渲染呈现
   │                              ├─ 临时编辑投影
   │                              └─ 字面源码 + token 装饰
   │
   ├─ 源码模式：单一 raw source block
   │       └─ 保存时直接写原始 buffer
   │
   └─ 导出：保存用 Markdown → 独立 HTML/PDF/Pandoc 管线
```

新 CommonMark CST 和 Native Adapter 位于旁路，尚未替换上图的生产导入。

## 2. 所有权与状态分层

### `DocumentTree`

`src/editor/tree.rs` 中的 `DocumentTree` 是 root 顺序和 parent/child 结构的唯一可变所有者，并维护可见 DFS 快照及反向索引。

结构修改必须优先经过 `with_structure_mutation`，使以下元数据在同一批次重建：

- root 顺序、父子关系和 UUID 链接；
- 可见 DFS 顺序及 entity/location 索引；
- list ordinal、render depth、quote/callout/footnote ancestry；
- 最后可见后代等结构查询信息。

协作者不应在多个模块分别修补这些字段，也不应在结构变化后继续复用旧行索引。

### `BlockRecord` 与 `InlineTextTree`

它们保存可序列化的文档数据：

- block kind、UUID、parent/content 关系；
- clean inline fragments 与样式；
- table、HTML 和 raw fallback 等持久数据。

Raw fallback 是保留源码的策略，不是错误状态，也不是允许随意丢失结构的兜底。

### GPUI `Block` entity

`Block` 在持久记录之外保存临时运行状态：

- focus、selection、IME、caret affinity；
- inline projection 及 display/clean 映射；
- 高亮、图片、表格和布局缓存；
- 诊断摘要、disclosure 和输入呈现状态。

这些临时状态不得被序列化，也不得因为展开或聚焦而改变文档 dirty 状态。

### `Editor`

`Editor` 负责窗口级协调：模式切换、保存、撤销、选择、焦点、滚动、导出以及所有 block/table-cell 事件。局部文本编辑可以发生在 `Block`，跨块结构变化由 `src/editor/events.rs` 集中处理。

表格 cell 是独立 `Block` entities，登记在 `Editor::table_cells`，不是 `DocumentTree` 节点。cell 编辑必须同步回表格的可序列化 `TableData`。

## 3. 文档生命周期

### 渲染模式导入

`Editor::from_markdown` 规范化换行后调用 `src/editor/document.rs`。当前导入器是自定义的逐行 block parser，不是 `pulldown-cmark` AST 的直接转换。

### 保存

- 渲染模式：由 block tree 序列化为 canonical Markdown。
- 源码模式：逐字保存 raw source buffer。

因此，从原始文件进入渲染模式再切到源码模式，展示的可能是 canonical serialization，而不是最初的字节序列。不支持或无法安全往返的语法必须保留 raw source，不能用近似结构悄悄替换。

### 模式切换与撤销

跨模式选择和撤销使用 **canonical source 的 UTF-8 byte offset**。撤销保存完整 source text 与 source-coordinate selection，恢复渲染模式时重新解析。

`src/editor/source_mapping.rs` 必须精确复现序列化产生的前缀、缩进、fence、table 和 root separator；不能只按可见字符位置猜测。

## 4. 三种呈现必须分开

### 普通渲染呈现

这是 block 的默认排列和绘制状态。`src/components/block/presentation.rs` 提供：

```rust
fn measure(&self, context: BlockLayoutContext, theme: &Theme) -> BlockMeasurement;
```

`BlockLayoutContext` 同时包含：

- `content_width`：实际居中正文栏宽，决定 wrapping 和高度；
- `viewport_width`：只用于需要视口上限的图形等内容。

测量和绘制必须消费同一正文宽度，不能各自从整个窗口宽度重新推导。

### 临时编辑投影

点击或聚焦后，block 可以临时展示 inline delimiter、Math/Mermaid source、图片属性、code language 或 table cell 编辑状态。投影有自己的 display text 和 display ↔ clean 映射，但它不是新的文档状态。

### 字面源码呈现

源码 text 保持字面不变。token 只添加颜色、样式和诊断 decoration，不能根据 token 重建 source string。源码模式下的选择、IME 和高亮都使用同一显示 buffer 的 UTF-8 byte range。

## 5. 大文档测量与滚动

滚动使用两级尺寸：

1. 未挂载行通过 `BlockPresentation::measure` 获得便宜、内容感知、宽度相关的估算。
2. 已挂载行通过相邻真实 layout bounds 得到精确 stride，并替换估算。

只挂载 viewport、overdraw 和必要的 focused island。完整文档的滚动范围来自所有行的估算/测量缓存，不要求挂载所有 block。

注意：

- row cache 以视觉行的第一个 block entity ID 为 key；
- callout/footnote 可能把多个 block 组成一个视觉行；
- 编辑组内任意 block，都必须定位并使该视觉行 owner 的缓存失效；
- 结构变化不能继续沿用旧 row index；
- 宽度变化会清除尺寸缓存；普通滚动不应向所有 block 重复分发上下文。

## 6. 内容事件与呈现事件

| 事件 | 含义 | 是否 dirty | 是否使布局失效 |
| --- | --- | --- | --- |
| `BlockEvent::Changed` | 内容或 kind 变化 | 是 | 是 |
| `BlockEvent::PresentationChanged` | 焦点、投影或 disclosure 等临时高度变化 | 否 | 是 |

诊断展开和 HTML disclosure 不得产生 undo 内容快照。临时呈现变化也不应触发不必要的全文结构重建。

## 7. 坐标体系

| 坐标 | 所属文本 | 主要消费者 |
| --- | --- | --- |
| 原始 source span | 输入 Markdown 原文 | lossless lexer、CommonMark CST |
| canonical source offset | 渲染树序列化后的 Markdown | 跨模式选择、撤销、source mapping |
| clean display offset | 不含临时 delimiter 的 inline visible text | 普通 inline 渲染与样式 |
| projected display offset | 临时展开 delimiter 后的 text | 编辑态 caret、selection、IME、局部高亮 |

这些坐标都是 UTF-8 **byte offset**，不是字符数、UTF-16 code unit 或显示列。跨层传递时必须显式映射，禁止混用。

## 8. 块级诊断

当前生产诊断来自 `src/components/markdown/syntax.rs` 的近似 `MarkdownParser`，不是 CommonMark CST。

原则：

- 每个 block 逻辑上拥有自己的 diagnostics；不做跨块级联报错。
- 普通 WYSIWYG 只显示一个可展开摘要，使用最高严重级别和数量。
- 编辑态和源码态可以显示精确本地 range。
- Raw fallback 和合法 CommonMark 文本不能自动算作错误。
- unmatched delimiter 按 CommonMark 规则可能只是普通文本；严格错误只用于明确的 Pica 扩展或严格策略。
- 诊断是 runtime-derived state，不进入持久文档内容。

现有严格代码 `VMD001`–`VMD004` 分别覆盖 code fence、math block、code span 和 inline math。它们不能被解释为 CommonMark 官方错误码。

## 9. 导出与外部进程

`src/export/` 从保存用 Markdown 开始，独立于 live-editor 导入：

- HTML 使用 `pulldown-cmark` 和主题 CSS；
- PDF 复用 themed print HTML，通过本地 Chrome/Chromium/Edge 生成；
- 额外格式后端通过可选的本地 Pandoc 进程，`PANDOC` 可指定 executable；当前菜单使用的 `ExportFormat` 仍只有 HTML/PDF，Pandoc 尚未接入完整 UI 工作流。

Pandoc 不得成为 lexer、parser、DocumentTree 或 GPUI 的核心依赖。调用外部进程使用参数数组，不拼接 shell 命令。

## 10. 配置、主题和语言

用户状态位于平台 `ProjectDirs` 的 `com.shihuaidexianyu.Pica` 目录，包括 `config.toml`、`.history`、`themes/` 和 `languages/`。

- 主题与语言包是部分配置，缺失项继承内置基值。
- 导入接受 JSON/JSONC；规范化保存为严格 JSON。
- UI 文本进入 i18n，视觉 token 进入 theme，不硬编码进编辑逻辑。
- 自动更新代码仍存在，但私有仓库的匿名 manifest/release 分发方式尚未确定，不能视为已验收能力。

## 11. 修改语法时的联动清单

任何影响语法或序列化的修改，都应检查以下路径，而不是只改当前渲染效果：

1. `editor/document.rs` 生产导入；
2. block/tree serializers 与 raw fallback；
3. `editor/source_mapping.rs`；
4. inline model、projection 和 display/clean 映射；
5. 选择、IME、模式切换与撤销；
6. HTML/PDF/Pandoc 导出预处理；
7. CommonMark shadow/native 测试（若触及新前端）；
8. 大文档测量与诊断坐标。

提交前按 [协作与开发指南](../CONTRIBUTING.md) 执行验证，并在 PR 中明确实际覆盖范围。
