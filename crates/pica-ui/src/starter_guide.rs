//! Interactive built-in live Markdown starter guide content (#598 M2.5).
//!
//! Pure L2 content module providing localized playable Markdown guides covering
//! Live Preview, `/` slash commands, LaTeX math, Mermaid diagrams, built-in
//! `:::fold` / `:::proof` containers, heading folding (`<!-- fold -->`), tables,
//! line bookmarks (`⌘F2`), unified full-text `⌘P`, and document export.

/// Default filename created in the workspace when opening the interactive starter guide.
pub(crate) const INTERACTIVE_STARTER_GUIDE_FILENAME: &str = "Pica-Starter-Guide.md";

const STARTER_GUIDE_ZH: &str = r#"# 欢迎使用 Pica · 交互式上手活文档

这份文档可以直接编辑、折叠、搜索与导出——把光标移到任意一行即可看到实时源码揭示。

## 1. 实时预览与 `/` 斜杠菜单

- 在任意空行输入 `/` 即可呼出块级插入菜单（标题、公式、代码、Mermaid、表格、折叠块）。
- 试试切换右上角或状态栏的视图模式：**实时预览（Live）** / **源码（Source）** / **只读阅读（Reading）**，垂直排版 1:1 零跳变。

## 2. 折叠与书签

### 可折叠标题小节 <!-- fold -->

点击标题旁的收起/展开按钮（或按 `⌥⌘/`）即可折叠整段内容；只读模式下同样可自由展开与收起。

- 按 `⌘F2` 在当前行添加/移除阅读书签，按 `⌥F2` 快速跳回。

:::fold 点击展开：内置 `:::fold` 折叠块
你可以在左侧 **Syntax Studio（语法工坊）** 中直接查看、预览并自定义 `:::fold` 与 `:::proof` 的样式，也可随时一键恢复默认。
:::

:::proof 勾股定理简证（内置 `:::proof` 块）
设直角三角形两直角边为 $a, b$，斜边为 $c$，则满足 $a^2 + b^2 = c^2$。
:::

## 3. 数学公式、流程图与表格

行内公式 $E = mc^2$ 与居中公式块：

$$
\int_0^\infty e^{-x^2}\,dx = \frac{\sqrt{\pi}}{2}
$$

```mermaid
flowchart LR
    Write["实时写作 (Live)"] --> Search["⌘P 文件与全文统一检索"]
    Search --> Review["Agent 协作与统一审阅"]
    Review --> Export["导出 PDF / Word / 静态站"]
```

| 快捷键 (macOS / Win-Linux) | 高频核心功能 |
| --- | --- |
| `⌘P` / `Ctrl+P` | 统一快速打开 + 实时全文内容检索 |
| `⌘⇧P` / `Ctrl+Shift+P` | 命令面板（所有操作与快捷键总览） |
| `⌥⌘/` / `Ctrl+Alt+/` | 折叠 / 展开当前标题小节 |
| `⌘F2` / `Ctrl+F2` | 切换当前行阅读书签 |
| `⇧⌘E` / `Ctrl+Shift+E` | 导出文档（PDF / Typst / DOCX / HTML） |
"#;

const STARTER_GUIDE_EN: &str = r#"# Welcome to Pica — Interactive Starter Guide

This live document is meant to be edited, folded, searched, and exported. Move your caret onto any formatted block to see live source reveal in action.

## 1. Live Preview & `/` Slash Menu

- Type `/` on any blank line to insert headings, LaTeX math, code blocks, Mermaid diagrams, tables, or collapsible blocks.
- Switch between **Live**, **Source**, and **Reading** modes with 1:1 vertical rhythm parity and zero layout jump.

## 2. Folding & Reading Bookmarks

### Collapsible Heading Section <!-- fold -->

Click the fold toggle next to this heading (or press `⌥⌘/` / `Ctrl+Alt+/`) to fold or expand the section—even in read-only Reading mode.

- Press `⌘F2` / `Ctrl+F2` to toggle a line bookmark and `⌥F2` / `Alt+F2` to jump back.

:::fold Click to expand: built-in `:::fold` block
Open **Syntax Studio** to inspect, customize, preview, or reset built-in `:::fold` and `:::proof` rules.
:::

:::proof Built-in `:::proof` block
For any right triangle with legs $a, b$ and hypotenuse $c$, we have $a^2 + b^2 = c^2$.
:::

## 3. LaTeX Math, Mermaid & Tables

Inline math $E = mc^2$ and display math:

$$
\int_0^\infty e^{-x^2}\,dx = \frac{\sqrt{\pi}}{2}
$$

```mermaid
flowchart LR
    Write["Live Writing"] --> Search["Cmd+P Unified File & Full-Text Search"]
    Search --> Review["Unified Agent Review"]
    Review --> Export["Export PDF / DOCX / Static Site"]
```

| Shortcut (macOS / Win-Linux) | Core Workflow |
| --- | --- |
| `⌘P` / `Ctrl+P` | Unified Quick Open + live full-text search |
| `⌘⇧P` / `Ctrl+Shift+P` | Command Palette |
| `⌥⌘/` / `Ctrl+Alt+/` | Fold / expand enclosing heading section |
| `⌘F2` / `Ctrl+F2` | Toggle reading bookmark on current line |
| `⇧⌘E` / `Ctrl+Shift+E` | Export document (PDF / Typst / DOCX / HTML) |
"#;

/// Returns localized interactive starter guide Markdown content.
#[must_use]
pub(crate) fn starter_guide_markdown(zh: bool) -> &'static str {
    if zh {
        STARTER_GUIDE_ZH
    } else {
        STARTER_GUIDE_EN
    }
}
