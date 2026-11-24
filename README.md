# Pica

Pica 是一个使用 Rust 与 GPUI 构建的原生轻量 Markdown 笔记工作台，不依赖 Electron、Tauri 或 WebView 作为编辑核心，并原生内置 MCP Server 以支持外部 AI Agent 精准读写与协同。

Pica 采用 **Buffer-First + 增量无损 Green/Red CST + 统一投影管线（`DisplayMap`）+ 单一虚拟化直绘 GPUI 视图 + 内置 MCP Server** 架构。

## 技术设计文档

- [技术设计索引](docs/README.md)：核心架构图、架构铁律与阅读顺序。
- [原生 Markdown 编辑器目标架构](docs/architecture.zh-CN.md)：`DocumentSession` / `PaneState` 与多窗格同步、`Rope` / `Transaction` / CoW Undo、`DisplayMap` 投影、WYSIWYG/IME/剪贴板/链接安全、`EditorCanvasElement` 直绘与 `DirtyFlags`/`ScrollAnchor`、分层诊断与 QuickFix、查找大纲、原子保存与统一 Pandoc 导出及可观测性。
- [Markdown 统一增量语法前端技术设计](docs/markdown-frontend.zh-CN.md)：Span-based 无损 Lexer、Open-Container Stack 增量块解析、懒加载行内 CST、Heading Slug、Frontmatter、`ReferenceIndex`、诊断引擎与增量同构 Fuzz 验收标准。
- [工作区与内置 MCP Server（AI-Native）技术设计](docs/mcp-server.zh-CN.md)：文件夹工作区、侧边栏文件树、全局跨文件搜索、双链索引、`DocumentRegistry`，以及内置 `pica-mcp` Server 的 Live-Attached/Headless 双模式、CST 级工具、乐观锁与审阅流。
- [协作与开发指南](CONTRIBUTING.md)：分支规范、Workspace 边界约束、验收矩阵与 PR 要求。
- [托管资源与优雅降级设计提案](docs/managed-assets.zh-CN.md)（**Proposed / 待验证**）：Pica 托管 `AssetStore`、`pica://asset`、可选 HTTPS 图床、Git/协作分工及 Pandoc 导出降级；不代表相关格式或 API 已冻结。

## 目标 Workspace 结构

```text
pica/
├── docs/                  # 唯一架构蓝图
├── crates/
│   ├── pica-buffer        # Rope (SumTree: UTF-8/UTF-16/Line/Anchor), BufferMetadata, Transaction, CoW Undo
│   ├── pica-markdown      # Span Lexer, 增量 Green/Red CST, Heading Slug, Diagnostics & QuickFix
│   ├── pica-editor        # DocumentSession, PaneState, 多窗格同步, Commands, DisplayMap, HeightSumTree, FindState
│   ├── pica-workspace     # DocumentRegistry, 文件夹工作区, .gitignore 文件树, 全局跨文件搜索, 双链与元数据索引
│   ├── pica-export        # CST → Pandoc JSON AST → pandoc 全格式统一导出
│   ├── pica-mcp           # 内置 MCP Server (stdio / 本地 IPC Live-Attached + Headless, 语义读写工具, 权限审阅)
│   ├── pica-ui            # 薄 GPUI 宿主: EditorView, EditorCanvasElement 直绘, 工作区侧边栏, Islands, Theme/i18n
│   └── pica-cli           # CLI 入口: `pica mcp` / 无头校验 / 导出 / 搜索
└── apps/
    └── pica-desktop       # 桌面应用入口: Single-Instance IPC 宿主, 文件监听与平台集成
```

## 里程碑计划

1. **M1**：`pica-buffer` + `pica-markdown`（CommonMark 652/652 + GFM/Pica/Frontmatter + Heading Slug + 增量同构 Fuzz）。
2. **M2**：`pica-editor` + `pica-workspace` 无头内核（`DocumentSession`/`PaneState`、多窗格同步、`DisplayMap`、`HeightSumTree`、`ScrollAnchor`、`FindState`、文件夹工作区、全局搜索、双链索引、合成压测）。
3. **M3**：`pica-export` + `pica-mcp`（CST → Pandoc JSON AST 全格式导出；标准 MCP Resources/Tools 与 Headless 模式验收）。
4. **M4**：`pica-ui` 直绘 GPUI 工作台（`EditorCanvasElement`、`DirtyFlags`、超长行防护、0ms 模式切换与分屏、侧边栏文件树/搜索/大纲、IME、诊断三态）。
5. **M5**：Single-Instance IPC + Live-Attached MCP 与 Agent Diff 审阅流、2D 表格 / 异步公式 / Mermaid / 安全图片 Islands、双格式剪贴板与 `AssetStore`、原子保存/外部监听/崩溃恢复、双层主题、i18n 与打包。
