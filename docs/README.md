# Pica 技术设计文档

本目录定义 **Pica 新一代原生 Markdown 编辑器的目标架构与核心设计规范**。仓库已清空历史实现，所有后续代码与评审均以本目录为唯一技术蓝图。

文档中的“必须”“不得”为强架构约束，“可以”表示允许替换的实现策略。

## 核心架构一览

Pica 采用 **Buffer-First + 增量无损 Green/Red CST + 统一投影管线（`DisplayMap`）+ 单一虚拟化 GPUI 视图** 架构：

```text
User Input / Key / IME / Widget Action
        │
        ▼
Pure Command Layer (pica-editor, 零 GPUI 依赖)
  Inspects (Rope, RedCst, Selection) → atomic Transaction(Vec<Edit>, Selection)
        │
        ▼
EditorState (不可变 / Copy-on-Write 结构共享)
  ├─ Rope (SumTree: O(log N) UTF-8 / UTF-16 / Line / Anchor)
  ├─ UndoHistory (O(1) CoW Rope 快照 + 反向 Transaction)
  ├─ Incremental Green/Red CST + ReferenceIndex
  └─ Layered Diagnostics + QuickFix (全部锚定 BufferOffset)
        │
        ├──────────────────────────────┬────────────────────┐
        ▼                              ▼                    ▼
DisplayMap (ProjectionPolicy)   Export Pipeline       LSP / AI CLI
  ├─ LiveWysiwyg (渲染编辑态)     CST → HTML / PDF     直接消费 CST、
  ├─ RawSource   (源码编辑态)     CST → Pandoc AST     诊断与 QuickFix
  └─ Split View  (同缓冲双视图)
        │
        ▼
HeightSumTree + ShapedLine LRU Cache (双向视口虚拟化)
        │
        ▼
Single GPUI EditorView (1 个 FocusHandle + 1 个 EntityInputHandler)
  ├─ 统一文本 / 选区 / 光标 / 内联原子盒绘制
  └─ Viewport-Mounted Islands (2D 表格 / 图片 / 公式 / Mermaid / 浮动 Popover)
```

## 架构铁律

1. **单一文本真相**：不可变 `Rope` 是编辑器唯一的持久化与运行时真相；不得再维护第二份独立可变文档树或 canonical 序列化回写链路。
2. **单一语法事实**：全系统只有 `pica-markdown` 一套统一前端，同时驱动渲染编辑、源码高亮、块级与文档级诊断、导出后端及未来 LSP/AI 工具，禁止多套解析器并存。
3. **极简两套坐标**：核心层只存在 `BufferOffset`（UTF-8 字节偏移）与 `DisplayPoint`（视觉投影坐标）；UTF-16 严格限制在 OS IME 边界并通过 `Rope` 摘要 $O(\log N)$ 换算。
4. **原生无损，告别 `RawMarkdown` 黑盒**：一切合法 Markdown 都按 CST 规则原生渲染或原样展示，不丢弃原始换行/空白/定界符，保存直接刷盘 `Rope`，最小化 git diff。
5. **诊断不污染语义、未闭合不级联炸屏**：采用“输入期容器感知自动配对”与“损坏态严格规范 CST + 单点非级联诊断 + 多策略 QuickFix”的组合契约。
6. **编译期强隔离**：通过 Cargo Workspace 将纯 Rust 核心层（`pica-buffer`、`pica-markdown`、`pica-editor`、`pica-export`）与薄 GPUI 宿主（`pica-ui`）彻底分离。

## 阅读顺序

1. [原生 Markdown 编辑器目标架构](architecture.zh-CN.md)
   定义 Buffer-First 范式、状态分层、`Rope`/`Transaction`/CoW Undo、`DisplayMap` 投影、WYSIWYG 交互与 Islands、单 `EditorView` 虚拟化、分层诊断与 QuickFix、统一导出、Cargo Workspace 边界及里程碑规划。
2. [Markdown 统一增量语法前端技术设计](markdown-frontend.zh-CN.md)
   定义 Span-based 无损 Lexer、Open-Container Stack 增量块解析、懒加载行内解析与 `ReferenceIndex`、Green/Red CST 数据模型、消费适配器、分层诊断引擎与 Property Fuzz 验收矩阵。
3. [协作与开发指南](../CONTRIBUTING.md)
   定义开发流程、Workspace 边界约束、验证门禁与 PR 检查矩阵。

## 文档维护

- 调整数据流、模块所有权、坐标映射、增量边界或诊断策略时，必须先更新本目录设计文档，再落地代码。
- 严禁将临时妥协或过渡黑盒写回核心架构契约。
- 私有文档、截图、凭据和个人配置不得进入文档或测试 fixture。
