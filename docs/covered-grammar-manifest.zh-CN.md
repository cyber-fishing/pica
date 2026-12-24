# 核心语法覆盖清单（Covered Grammar Manifest）

本清单与 `crates/pica-markdown/src/custom_syntax/manifest.rs` 中的 `COVERED_GRAMMAR_MANIFEST` 保持机器同步，定义 Pica 两层语法契约（[#594](https://github.com/cyber-fishing/pica/issues/594)）中 Layer 1 的保护范围与配置层叠优先级。

## 配置优先级层（从低到高）

```text
core < builtin-endogenous < pack-theme < workspace < user-override
```

1. `core`：CommonMark、GFM、数学公式、Mermaid 与 YAML Frontmatter 核心标准层。
2. `builtin-endogenous`：Pica 内生扩展（`:::fold`、`:::proof`、`<!-- fold -->`、`> [!CALLOUT]`、`==highlight==`）。
3. `pack-theme`：主题包 / 语法包声明的 Layer 2 规则。
4. `workspace`：工作区根目录 `.pica-syntax.toml` 与 `.pica-lang.toml`。
5. `user-override`：用户显式声明 `override_core = true` + `override_target` 的受控覆写。

## Layer 1 核心语法覆盖表

| Grammar ID | 子层 | 语法形式 | 默认强保护 | 允许受控覆写 (`override_core`) |
| --- | --- | --- | --- | --- |
| `heading` | CommonMark | `#` / `##` / Setext 标题 | 是 | 否 |
| `bold` | CommonMark | `**bold**` / `__bold__` | 是 | 是 |
| `italic` | CommonMark | `*italic*` / `_italic_` | 是 | 是 |
| `inline_code` | CommonMark | `` `code` `` | 是 | 否 |
| `fenced_code` | CommonMark | ```` ``` ```` / `~~~` | 是 | 否 |
| `blockquote` | CommonMark | `> ...` | 是 | 否 |
| `list` | CommonMark | `- ` / `+ ` / `1. ` | 是 | 否 |
| `link` | CommonMark | `[text](url)` | 是 | 否 |
| `image` | CommonMark | `![alt](src)` | 是 | 否 |
| `thematic_break` | CommonMark | `---` / `***` | 是 | 是 |
| `table` | GFM | `\| col \| col \|` | 是 | 否 |
| `task_list` | GFM | `- [ ]` / `- [x]` | 是 | 否 |
| `strikethrough` | GFM | `~~del~~` | 是 | 是 |
| `footnote` | GFM | `[^1]` | 是 | 否 |
| `inline_math` | Math & Media | `$...$` | 是 | 否 |
| `display_math` | Math & Media | `$$...$$` | 是 | 否 |
| `mermaid` | Math & Media | ```` ```mermaid ```` | 是 | 否 |
| `frontmatter` | Math & Media | `---\n...\n---` | 是 | 否 |
| `highlight` | Pica Endogenous | `==highlight==` | 是 | 是 |
| `callout` | Pica Endogenous | `> [!NOTE]` | 是 | 是 |
| `fold_comment` | Pica Endogenous | `<!-- fold -->` | 是 | 否 |
| `fenced_container` | Pica Endogenous | `:::fold` / `:::proof` | 是 | 是 |

## Layer 2 扩展与 `.pica-lang.toml` 编译器硬边界

1. 底层 `Rope` 永远为 100% 字节无损纯文本 Markdown，无二进制锁定。
2. 仅允许声明式、可终止、线性时间（`O(N)`）规则；禁止图灵完备宏展开与左递归。
3. 每条规则必须显式声明编辑语义（`inline_editable_span` / `atomic_island` / `read_only_adornment`）与可读导出降级策略。
4. 导出 Lowering（Pandoc JSON AST / Typst）仅发射受控白名单数据节点，禁止工作区配置注入任意原生脚本。
