# Pica 技术设计文档

本目录定义 **Pica 原生 Markdown 编辑器的架构设计与核心规范**，所有代码实现与评审均以本目录为唯一技术蓝图。

文档中的“必须”“不得”为强架构约束，“可以”表示允许替换的实现策略。

## 核心架构一览

Pica 采用 **Buffer-First + 增量无损 Green/Red CST + 统一投影管线（`DisplayMap`）+ 单一虚拟化直绘 GPUI 视图** 架构：

```text
User Input / Key / Pointer / IME / Widget Action
        │
        ▼
Pure Command Layer (pica-editor, 零 GPUI 依赖)
  Inspects (DocumentSession, PaneState) → atomic Transaction(Vec<Edit>, Selection)
        │
        ▼
DocumentSession (文档级共享真相，CoW 结构共享，支持多分屏共享)
  ├─ Rope + BufferMetadata (UTF-8 / UTF-16 / Line / Anchor / CRLF)
  ├─ UndoHistory (O(1) CoW Rope 快照 + 反向 Transaction)
  ├─ Incremental Green/Red CST + ReferenceIndex + Outline
  └─ Layered Diagnostics + QuickFix (全部锚定 BufferOffset)
        │
        ├──────────────────────────────┬────────────────────┐
        ▼                              ▼                    ▼
PaneState (每窗格独立)           Export Pipeline       LSP / AI CLI
  ├─ DisplayMap (Live / Raw)      CST → Pandoc JSON    直接消费 CST、
  ├─ FindState / ScrollAnchor     AST (stdin) →        诊断与 QuickFix
  └─ HeightSumTree / DirtyFlags   pandoc --from=json
        │
        ▼
BlockLayoutCache (LRU) + Async Sub-Renderers (LaTeX / Mermaid / Image / Tree-sitter)
        │
        ▼
Single GPUI EditorView + EditorCanvasElement (绕过 Taffy 正文直绘)
  ├─ GPU 分批绘制 (背景 / 选区 / 字形 / SVG / 波浪线 / 光标 / 滚动条)
  └─ Viewport-Mounted Islands (2D 表格 / 浮动 Popover / 工具浮层)
```

## 架构铁律

1. **单一文本真相**：不可变 `Rope` 是编辑器唯一的持久化与运行时真相，系统不维护第二份独立可变文档树；`DocumentSession` 与窗格级 `PaneState` 分离，原生支持分屏与多窗格。
2. **单一语法事实**：全系统只有 `pica-markdown` 一套统一前端，同时驱动渲染编辑、源码高亮、块级与文档级诊断、导出后端及未来 LSP/AI 工具，禁止多套解析器并存。
3. **极简两套坐标**：核心层只存在 `BufferOffset`（UTF-8 字节偏移）与 `DisplayPoint`（视觉投影坐标）；UTF-16 严格限制在 OS IME 边界并通过 `Rope` 摘要 $O(\log N)$ 换算。
4. **全程无损与安全持久化**：一切合法 Markdown 都按 CST 规则原生渲染或原样展示，完整保留原始换行、空白与定界符；通过原子写入落盘 `Rope` 并结合外部变更监听与崩溃恢复保障文件安全。
5. **正文直绘与精确脏位**：正文视口通过单一 `EditorCanvasElement` 绕过 Taffy 直绘，配合 `DirtyFlags`、`BlockLayoutCache`、`HeightSumTree` + `ScrollAnchor` 补偿与全异步子渲染，确保 120fps 与零跳屏。
6. **诊断不污染语义、未闭合不级联炸屏**：采用“输入期容器感知自动配对（IME 组合态冻结）”与“损坏态严格规范 CST + 单点非级联诊断 + 多策略 QuickFix”的组合契约。
7. **编译期强隔离**：通过 Cargo Workspace 将纯 Rust 核心层（`pica-buffer`、`pica-markdown`、`pica-editor`、`pica-export`）与薄 GPUI 宿主（`pica-ui`）彻底分离。

## 阅读顺序

1. [原生 Markdown 编辑器目标架构](architecture.zh-CN.md)
   定义 Buffer-First 范式、`DocumentSession`/`PaneState` 分层、`Rope`/`Transaction`/CoW Undo、`DisplayMap` 投影、WYSIWYG/IME/剪贴板契约、`EditorCanvasElement` 直绘与 `DirtyFlags`/`ScrollAnchor`、分层诊断与 QuickFix、查找大纲、原子保存与统一导出、Workspace 边界及里程碑规划。
2. [Markdown 统一增量语法前端技术设计](markdown-frontend.zh-CN.md)
   定义 Span-based 无损 Lexer、Open-Container Stack 增量块解析、懒加载行内解析与 `ReferenceIndex`、Frontmatter、Green/Red CST 数据模型、消费适配器、分层诊断引擎与 Property Fuzz 验收矩阵。
3. [协作与开发指南](../CONTRIBUTING.md)
   定义开发流程、Workspace 边界约束、验证门禁与 PR 检查矩阵。

## 文档维护

- 调整数据流、模块所有权、坐标映射、增量边界或诊断策略时，必须先更新本目录设计文档，再落地代码。
- 严禁将临时妥协或过渡黑盒写回核心架构契约。
- 私有文档、截图、凭据和个人配置不得进入文档或测试 fixture。
