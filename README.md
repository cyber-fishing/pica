<div align="center">
  <img src="docs/assets/pica.svg" alt="Pica 图标" width="120" height="120">

  # Pica

  **写 Markdown，也给 AI Agent 一个可靠的编辑接口。**

  Rust · Rune · 本地文件 · CLI 控制面与 Agent Skill
</div>

Pica 是一个原生、轻量的 Markdown 笔记工作台。桌面端完全基于 Rust 与 [Rune](https://github.com/anomalyco/rune) GPU 原生界面构建，不使用 Electron、Tauri、WebView 或 GPUI；你的笔记始终是工作区里的普通 `.md` 文件，可直接用 Git 管理，也能被任意外部工具读取。

无论输入来自键盘、鼠标还是 AI Agent，Pica 都让编辑、实时预览、诊断、搜索、导出与 CLI 控制共享同一份 `Rope` 文档真相与同一条无损 CST 语法管线。

## 为长期写作而设计

- **原生 Rune 工作台与克制的视觉层级**：借鉴 OpenCode Rune 的三层表面层级（窗口壳层 / 圆角文档舞台卡片 / 浮层控件），统一标题栏图标区、左侧分组 Activity Bar、100% 全高文件树、右侧可折叠且可拖拽调宽的独立大纲栏，以及单一的 `源码 | 实时预览` 分段切换。
- **忠实于 Markdown**：统一增量无损 Green/Red CST（`pica-markdown`）支持 CommonMark 0.31.2、GFM、YAML/TOML Frontmatter 与 Pica 扩展，完整保留原始文本、空白与换行；大文档自动启用 `El::virtual_rows` 虚拟化与滚动期异步渲染合并。
- **不只是纯文本**：YAML Frontmatter 卡片、Callout 卡片、交互式 2D GFM 表格、RaTeX 行内/块级数学公式、原生 GPU 矢量 Mermaid（支持缩放平移）、Tree-sitter 围栏代码高亮、查找替换、诊断波浪线与 QuickFix 全部进入同一条渲染管线。
- **完整的本地媒体与多模态预览**：支持常见本地图片（含空 alt `![](...)`、Retina/4K 大图、SVG 矢量图、工作区根路径 `/assets/...`、HTML `<img>` 及段落内图片）、音视频嵌入与独立资源查看器，以及基于纯 Rust `hayro` 的 PDF 分屏阅读与页码跳转链接（`[笔记](slides.pdf#page=3)`）。
- **工作区就在文件夹里**：文件树、跨文件全文搜索、文档大纲、双链与反向链接索引围绕普通目录运行，无需导入私有数据库；内置工作区 Git、GitHub 账号与文档站发布、飞书同步及 17 个可即时启停的官方插件。
- **为意外留好后路**：原子写入落盘、外部修改冲突三方对比、本地崩溃恢复快照、多标签与分屏会话恢复；支持浅色/深色/跟随系统主题与 English / 简体中文界面。

## CLI-First 控制面与 AI Agent 协作

Pica 提供统一的 **`pica` 命令行控制面**，面向脚本与 AI Agent 设计，无需配置常驻 MCP 桥接即可直接操控文档与界面（完整 Agent 使用约定见 [`skills/pica/SKILL.md`](skills/pica/SKILL.md)）：

- **Live-First，无头自动回退**：桌面端运行时，`pica status / open / ui / doc / proposal / call` 通过当前用户本地 Unix Socket（`pica-ipc`）直接操作运行中的内存 `Rope`、Undo 栈、编辑器选区、5 秒 Agent 编辑高亮和审阅队列；桌面未运行时，`pica doc` 与 `pica call` 自动回退到同一套 CST 引擎的本地磁盘模式（也可用 `--live` 或 `--headless` 强制指定）。
- **受控而非盲写**：所有写命令均要求 `--revision`（乐观锁防覆盖人类未保存改动）、强制工作区规范路径沙箱，并支持 `read-only`、`review-required`（进入桌面审阅队列展示精确 Diff）与 `auto-apply` 三级写权限。

```bash
# 查看运行中的桌面状态、当前工作区与待审阅提案
pica status --json

# 在桌面窗口中打开文件夹或文档，并定位到指定标题
pica open /path/to/notes --json
pica ui reveal notes/design.md --section architecture --workspace /path/to/notes --json

# 读取文档结构、正文与当前 revision，再按章节无损编辑
pica doc outline notes/design.md --workspace /path/to/notes --json
pica doc read notes/design.md --workspace /path/to/notes --json
pica doc edit-section notes/design.md \
  --revision 1 \
  --section architecture \
  --op replace \
  --client "agent" \
  --workspace /path/to/notes --json <<'EOF'
更新后的章节正文，完整保留其他区域的原始格式与空白。
EOF

# 审阅 review-required 模式下提交的 Agent 提案
pica proposal list --workspace /path/to/notes --json
pica proposal accept 1 --workspace /path/to/notes --json
```

## 快速开始

最低支持 Rust 版本（MSRV）为 **1.92**（见 [`Cargo.toml`](Cargo.toml) 的 `rust-version`）。`rust-toolchain.toml` 指定 `stable` 通道并附带 `rustfmt` 与 `clippy`。

```bash
git clone https://github.com/shihuaidexianyu/pica.git
cd pica

# 编译桌面工作台与 CLI
cargo build --locked -p pica-desktop -p pica-cli

# 打开笔记文件夹、指定 Markdown 文件，或直接进入欢迎页
./target/debug/pica-desktop /path/to/notes
# 也可使用 cargo run（开发期直接执行二进制可避免将编译耗时计入首帧启动统计）
cargo run -p pica-desktop -- /path/to/notes
```

### 常用批处理 CLI

```bash
# 诊断检查整个工作区或单篇笔记（支持 JSON 输出，供 CI 与 Agent 消费）
pica check --workspace /path/to/notes
pica check --workspace /path/to/notes --format json note.md

# 使用与桌面端一致的 CST 规则预览、检查或写回格式化结果
pica format --workspace /path/to/notes note.md
pica format --workspace /path/to/notes --check note.md
pica format --workspace /path/to/notes --write note.md

# 全文搜索（纯文本或正则；结果截断或跳过不可读文件时返回退出码 3）
pica search "待办" --workspace /path/to/notes
pica search "^# " --workspace /path/to/notes --regex

# 导出单篇文档、构建静态站点或发布到 Git 分支
pica export note.md --to html --output note.html
pica export note.md --to docx --output note.docx
pica export-site --workspace /path/to/notes --output dist/site
pica publish-site --workspace /path/to/notes --branch gh-pages
```

HTML、DOCX、EPUB、ODT、RTF、LaTeX、Typst、PPTX、Plain、Markdown 与 PDF 均由同一份 `pica-markdown` CST 转换为 Pandoc JSON AST 后通过随包 Pandoc / Typst 运行时导出（不调用 Pandoc 的 Markdown 解析器）。

## 一份文档，一条数据流

```text
                       ┌─ pica-rune-ui：Rune 原生桌面工作台、实时预览与富媒体 Islands
Rope ─ Transaction ────┼─ pica-markdown：唯一无损增量 Green/Red CST、诊断与 QuickFix
  (pica-buffer /       ├─ pica-workspace：文件树、跨文件搜索、大纲、双链与安全持久化
   pica-editor)        ├─ pica-export：CST → Pandoc JSON AST → 多格式与静态站导出
                       └─ pica-cli / pica-ipc / pica-mcp：Live 控制面、审阅流与无头调用
```

不可变 Copy-on-Write `Rope` 是唯一文本真相，`pica-markdown` 是唯一 Markdown 语法前端。`pica-workbench` 与所有核心 crate 保持零 UI 框架依赖，仅 `pica-rune-ui` 与 `pica-desktop` 链接 Rune（且不使用 Rune 的 `TextEdit` 或外部 Markdown 解析器处理文档正文），由 `scripts/check-boundaries.sh` 在编译依赖图上强制守护。

## 项目状态

Pica 仍处于积极开发阶段，部分接口、配置项和交互细节可能继续演进。桌面端已完成向纯 Rune 架构的切换，提供三平台打包与自动化视觉回归脚本；安装包签名、公证、自动更新以及远程图片默认拉取与磁盘缓存仍在规划中（本地图片预览与资源查看已可用）。详细能力清单见 [`docs/feature-status.zh-CN.md`](docs/feature-status.zh-CN.md)。

## 许可

Pica 目前闭源，版权所有，保留一切权利。仓库不附带开源许可证，未经授权不得复制、分发或用于其他产品。

## 文档与贡献

- [技术设计索引](docs/README.md)：系统图、架构铁律、ADR 列表与文档阅读顺序。
- [Rune 工作台架构与验收状态](docs/rune-ui-wip.zh-CN.md)：Rune 桌面宿主的模块结构、交互设计与真机验收清单。
- [编辑器架构](docs/architecture.zh-CN.md)：Buffer、CST、投影、编辑命令与持久化设计。
- [Markdown 前端](docs/markdown-frontend.zh-CN.md)：无损增量语法树与诊断规范。
- [Agent CLI Skill](skills/pica/SKILL.md)：面向 AI Agent 的 `pica` CLI 完整命令与工作流约定。
- [协作与开发指南](CONTRIBUTING.md)：Workspace 边界红线、改动检查矩阵与提交流程。

提交代码前运行完整验证门禁与自动化视觉检查：

```bash
./scripts/check.sh
python3 scripts/rune-visual-check.py --build
```
