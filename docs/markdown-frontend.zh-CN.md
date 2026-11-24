# Markdown 前端技术路线

本文区分当前生产编辑器、正在建设中的 CommonMark 前端，以及后续生产迁移门禁。目标是让同一份源码信息可靠地支持 GPUI 渲染、编辑投影、源码高亮、诊断和导出，而不是再增加一个彼此不一致的预览解析器。

## 1. 目标与非目标

### 目标

- 以 CommonMark 0.31.2 为标准语义基线。
- lexer 保留所有字符、trivia、空白、换行和原始 UTF-8 span。
- CST 节点保留原始 source range 与结构关系。
- Native Adapter 只在运行时能安全表达时生成原生结构，否则保守保留 Raw Markdown。
- 渲染、保存、源码映射、选择和撤销使用可验证的一致坐标。
- 诊断局部化，不让一个 malformed block 级联污染整篇文档。

### 非目标

- 不以 CommonMark 合规测试数量代替编辑器交互验收。
- 不用 Pandoc 替换 Pica 原生 lexer、parser、DocumentTree 或 GPUI 渲染。
- 不为了生成更漂亮的 block 而重写、丢弃或发明源文本。
- 不把 unmatched delimiter 一概视为标准 Markdown 错误。

## 2. 两条当前路径

### 生产路径

```text
source
  → src/editor/document.rs
  → legacy InlineTextTree / BlockRecord
  → DocumentTree
  → GPUI editor
```

当前高亮和严格诊断另由近似 `MarkdownParser` 对 block 的 current display text 生成 token 和 diagnostics。

### 新前端路径

```text
source
  → lossless lex(source)
  → CommonMarkParser::parse
  → source-preserving CommonMark CST
  → to_native_document（当前仅测试内部）
  → NativeBlockDocument
  → 测试中的原生 BlockRecord / DocumentTree 验证
```

`src/components/markdown/commonmark.rs` 目前仅在 `#[cfg(test)]` 下导出 `NativeBlockDocument` 和 `to_native_document`。这意味着 Native Adapter 是真实实现，但尚未成为生产入口。

## 3. Lossless lexer

`src/components/markdown/syntax.rs` 的 `lex` 为每个 Unicode scalar value 生成一个 token，并保存半开 UTF-8 byte span。

原则：

- 不预先决定字符的语法角色；token kind 与 parser 的 grammatical class 分离。
- 空白、换行和 blank line 不丢弃。
- 未识别结构可以降级为 Text，不删除字符。
- 所有 token 按原 source 顺序排列，可以用 span 切回原文。

目前单字符 token 结构优先保证无损和可诊断性。只有在性能数据证明必要时，才考虑合并 token 或改变存储布局；优化不能改变 span 语义。

## 4. CommonMark CST

`CommonMarkParser` 在 lossless tokens 上构建 block 和 inline CST。节点包含：

- `CommonMarkNodeKind`；
- 原始 `SourceSpan`；
- 有序 children；
- fence info 等节点特定的 source metadata。

标准 dialect 与 Pica 扩展分离。Math、Mermaid、footnote、superscript/subscript 等扩展不能反向改变标准 CommonMark 的 delimiter 和文本语义。

测试 HTML renderer 只用于验证标准语义，不是产品 GPUI renderer。

## 5. Native Adapter

`src/components/markdown/commonmark/native.rs` 输出 `NativeBlockDocument`：

- flat pre-order `BlockRecord` 列表；
- root UUID 顺序和 parent/content 层次；
- link reference registry；
- image reference registry。

Adapter 直接从 inline CST 构造 `InlineFragment`，避免把标准节点先转成另一种 Markdown 再重复解析。

### Raw fallback 规则

当现有 runtime/serializer 无法稳定表达某个结构时，Adapter 使用 Raw Markdown record 保存对应 source。典型风险包括：

- 复杂嵌套或 container indentation；
- ordered-list start 与复杂 child indentation；
- 多行 heading、lazy continuation；
- 嵌套 emphasis/link、空 link、link 内 image；
- dangerous destination/entity 或容易重复转义的内容；
- 空 code content 与单个 blank code line 等序列化歧义。

Fallback preflight 应保持上下文化的单次 DFS，避免每个节点重复扫描整个 subtree 导致平方级开销。

Raw fallback 不自动产生诊断，也不等于导入失败。

## 6. 已有验证基线

以下是最近完成前端工作时记录的基线，不是永久免回归声明：

- CommonMark 0.31.2 官方案例：**652/652**。
- canonical gate：622 个案例 byte-identical；30 个仅涉及 Raw HTML root 最终换行差异；没有已接受的实质语义差异。
- legacy/native shadow report：276/652 结构完全一致。该数字只描述结构相似度，**不是正确率**。
- Native records 已在测试中挂载为真实 GPUI Blocks 和 `DocumentTree`，再执行 canonical serialization、reparse 和官方 HTML 对比。

任何后续结果必须附带实际命令、日期和差异分类。不能用 shadow 完全一致的比例代替语义、编辑和交互门禁。

## 7. 坐标与诊断要求

新 CST span 属于原始输入；编辑器撤销和跨模式选择属于 canonical source；投影选择属于 projected display。三者必须显式映射。

当前诊断代码：

| 代码 | 含义 | 性质 |
| --- | --- | --- |
| `VMD001` | 未闭合 code fence | 严格编辑器诊断 |
| `VMD002` | 未闭合 math block | Pica 扩展诊断 |
| `VMD003` | 未闭合 inline code span | 严格编辑器诊断 |
| `VMD004` | 未闭合 inline math | Pica 扩展诊断 |

这些不是 CommonMark 官方错误码。CommonMark 对许多未匹配 delimiter 的定义就是普通文本，不能为了“更严格”而改坏标准语义。

后续让诊断直接消费 CST 时，还需要给出 CST source span → canonical/source display → projected display 的可靠映射，不能直接把原始 span 画到投影文本上。

## 8. 生产迁移阶段

### 阶段 A：补齐 Native 编辑回归

- 覆盖 importer、serializer、source mapping 和 root/container 边界。
- 覆盖 focus、caret、selection、IME、Enter、Backspace、paste、undo/redo。
- 覆盖 table cell、reference registry、footnote 和图片上下文。
- 覆盖大文档测量、结构变化与 grouped-row invalidation。
- 保留所有 Raw fallback 和 canonical round-trip 测试。

### 阶段 B：受控 shadow 运行

- 在同一输入上运行 legacy 与 native，记录结构、canonical Markdown 和关键交互差异。
- 将差异按“合法表示差异”“可接受 canonical 差异”“语义/编辑错误”分类。
- shadow 不一致不能直接当作失败，但必须解释，不能静默忽略。

### 阶段 C：显式开关接入生产

- 增加明确的内部导入开关和回退策略。
- 默认切换前通过完整编辑回归，而非只通过官方语义测试。
- 不用静默 fallback 隐藏 native bug；测试模式应能暴露并定位失败。
- 切换时同步更新本文档、架构状态表和协作者指南。

### 阶段 D：统一诊断与源码装饰

- 让 block 诊断消费标准 CST 或明确的扩展分析结果。
- 保持 block-local 摘要与编辑/source 精确 range 的呈现策略。
- 保持原始 source 字面不变，token 只负责 decoration。

### 阶段 E：扩展方言

在标准层稳定后，再系统化接入 GFM 和 Pica 扩展。扩展必须显式启用、独立测试，并验证编辑器与导出端的对应支持。

## 9. 修改检查清单

语法相关 PR 至少回答：

- 原始 source 是否能无损保留？
- canonical serialization 是否改变语义？
- source mapping 是否覆盖新增 prefix/fence/table/indentation？
- clean 与 projected display 的映射是否仍然成立？
- 源码选择、IME 和撤销是否使用正确坐标？
- Raw fallback 是否保守且不会产生伪诊断？
- live editor 与 export 是否都需要修改？
- 是否新增回归测试并实际运行？

常用定向命令：

```bash
cargo test commonmark --locked
cargo test native_ --locked
cargo test diagnostic --locked -- --nocapture
cargo test source_mapping --locked
```

完整验证和已知例外见 [协作与开发指南](../CONTRIBUTING.md)。
