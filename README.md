# Pica

Pica 是一个使用 Rust 与 GPUI 构建的原生 Markdown 桌面编辑器，不依赖 Electron、Tauri 或 WebView 作为编辑核心。

Pica 采用 **Buffer-First + 增量无损 Green/Red CST + 统一投影管线（`DisplayMap`）+ 单一虚拟化 GPUI 视图** 架构。

## 技术设计文档

- [技术设计索引](docs/README.md)：核心架构图、架构铁律与阅读顺序。
- [原生 Markdown 编辑器目标架构](docs/architecture.zh-CN.md)：`DocumentSession` / `PaneState`、`Rope` / `Transaction` / CoW Undo、`DisplayMap` 投影、WYSIWYG/IME/剪贴板、`EditorCanvasElement` 直绘与 `DirtyFlags`/`ScrollAnchor`、分层诊断与 QuickFix、查找与大纲、原子保存与统一导出及 Cargo Workspace 规划。
- [Markdown 统一增量语法前端技术设计](docs/markdown-frontend.zh-CN.md)：Span-based 无损 Lexer、Open-Container Stack 增量块解析、懒加载行内 CST、Frontmatter 与 `ReferenceIndex`、诊断引擎与增量同构 Fuzz 验收标准。
- [协作与开发指南](CONTRIBUTING.md)：分支规范、Workspace 边界约束、验收矩阵与 PR 要求。

## 目标 Workspace 结构

```text
pica/
├── docs/                  # 唯一架构蓝图
├── crates/
│   ├── pica-buffer        # Rope (SumTree: UTF-8/UTF-16/Line/Anchor), BufferMetadata, Transaction, CoW Undo
│   ├── pica-markdown      # Span Lexer, 增量 Green/Red CST (CommonMark/GFM/Pica/Frontmatter), Diagnostics & QuickFix
│   ├── pica-editor        # DocumentSession, PaneState, 纯函数编辑命令, DisplayMap, HeightSumTree, FindState
│   ├── pica-export        # CST → Pandoc JSON AST → pandoc 全格式统一导出
│   ├── pica-ui            # 薄 GPUI 宿主: EditorView, EditorCanvasElement 直绘, Islands, Theme/i18n/Config
│   └── pica-cli           # 无头校验 / 导出 / LSP / AI JSON 工具
└── apps/
    └── pica-desktop       # 桌面应用入口、文件监听与平台集成
```

## 里程碑计划

1. **M1**：`pica-buffer` + `pica-markdown`（CommonMark 652/652 + GFM/Pica/Frontmatter + 增量同构 Fuzz）。
2. **M2**：`pica-editor` 无头内核（`DocumentSession`/`PaneState`、`DisplayMap`、`HeightSumTree`、`ScrollAnchor`、`FindState`、结构化命令、10 MB 压测）。
3. **M3**：`pica-export` 统一 Pandoc 导出（CST → Pandoc JSON AST → `pandoc --from=json` 输出 HTML / PDF / DOCX / EPUB 等全格式）。
4. **M4**：`pica-ui` 直绘 GPUI 宿主（`EditorCanvasElement`、`DirtyFlags`、超长行防护、0ms 模式切换与分屏、IME、查找、诊断三态）。
5. **M5**：2D 表格 / 异步公式 / Mermaid / 图片 Islands、双格式剪贴板与 `AssetStore`、原子保存/外部监听/崩溃恢复、双层主题、i18n 与打包。
