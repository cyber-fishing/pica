<div align="center">
  <img src="docs/assets/pica.svg" alt="Pica Logo" width="112" height="112">

  # Pica

  **纯本地、原生 GPU 驱动的 Rust Markdown 知识工作台，也是 AI Agent 可靠的 CLI-First 写作控制面。**

  *Native GPU Markdown workbench in pure Rust (Rune, zero Electron) — local-first `.md` files, lossless CST, zero-intrusion sidecar comments, sandboxed JS plugins, and a pure CLI-first interface for AI agents.*

  [![Release](https://img.shields.io/github/v/release/cyber-fishing/pica?label=Download)](https://github.com/cyber-fishing/pica/releases/latest)
  [![CI](https://github.com/cyber-fishing/pica/actions/workflows/ci.yml/badge.svg)](https://github.com/cyber-fishing/pica/actions/workflows/ci.yml)
  [![License: Apache-2.0](https://img.shields.io/badge/License-Apache--2.0-blue.svg)](LICENSE)
  [![Plugins & SDK: MIT](https://img.shields.io/badge/Plugins%20%26%20SDK-MIT-2ea44f.svg)](examples/plugins/LICENSE)
  [![Rust 1.99.1+](https://img.shields.io/badge/Rust-1.99.1%2B-orange.svg)](Cargo.toml)
  [![unsafe_code: forbid](https://img.shields.io/badge/unsafe__code-forbid-success.svg)](Cargo.toml)
  [![cyber-fishing](https://img.shields.io/badge/org-cyber--fishing-6f42c1.svg)](https://github.com/cyber-fishing)
</div>

---

Pica 是一个完全用 **Rust** 与 [**Rune GPU 原生界面引擎**](https://github.com/anomalyco/rune) 构建的跨平台桌面 Markdown 工作台——不使用 Electron、Tauri、WebView 或任何浏览器内核。

[下载最新稳定版](https://github.com/cyber-fishing/pica/releases/latest) · [v1.0.0 下载与版本说明](docs/releases/v1.0.0.md) · [安装和更新](docs/desktop-release.zh-CN.md)

macOS 支持 Apple 芯片和 Intel，Windows 与 Linux 支持 x86_64。安装包包含桌面应用、`pica` 命令行和离线导出工具。打开 **设置 → 关于 → 检查更新** 即可从 GitHub Releases 下载匹配当前安装方式的新版。

你的每一篇笔记始终是本地文件夹里普普通通的 `.md` 文件，不需要导入私有数据库，不夹带任何专有语法污染，落盘时逐字节保留原始换行（CRLF/LF）、BOM 与未触碰空白。无论你是亲手写作、整理图文资料、写批注，还是让外部 AI Agent 读写与审阅文档，所有入口都共享同一份不可变 `Rope` 文本真相与同一套无损增量 Markdown 语法树（`pica-markdown`）。

---

## 核心特性

### 1. 轻快克制的原生写作与工作台
- **键盘优先紧凑启动器（`560×500`）**：启动即达，方向键 / 实时搜索 / `⌘1–9`（`Ctrl+1–9`）一秒进入随手记、最近工作区、文件夹或外部单文件；配合系统菜单栏常驻托盘随时唤起。
- **独立可导航随手记（Quick Note / Inbox）**：独立 `900×640` 常规笔记窗口，不覆盖主工作台持久化窗口尺寸；支持原子防冲突新建与虚拟化收件箱侧栏，并可通过 `Plan → Commit → Source Cleanup` 崩溃安全流水线将随手记连同附件一键归档进任意工作区。
- **单文件零污染模式**：双击或命令行打开任意散落 `.md` 文件时，绝不在宿主目录生成缓存、索引或隐藏文件夹。
- **三模态编辑与专业工作台**：顶部单一控件在 **`源码`**（带等宽行号）、**`实时预览`**（定界符智能折叠）与 **`只读`**（锁定防误触、保留选区与词条查看）之间切换；支持最多 4 窗格分屏、成对包裹与 IME 组合态保护、本地历史时间线与三视图词级差异恢复、统一粒度通知胶囊与中英文双语界面。
- **独立语法与样式工坊（Syntax Studio）**：宽窄自适应排版工作台，将可视化调参与 TOML 规范草稿合二为一，显式区分全局 `settings.toml` 与工作区 `.pica-syntax.toml`；支持 17 种内置语法与线性时间用户自定义语法块、由 `layout_audit` 永久守护防重叠的 `DocumentStyleSheet` 排版引擎，以及 `pica style` 实时热重载。

### 2. 无损 Markdown 语法树与原生 GPU 富内容
- **自研唯一无损增量 CST（`pica-markdown`）**：完整通过 CommonMark 0.31.2 全部 652 项官方规范，原生支持 GFM（含表格 `\|` 转义与完整 2D 单元格富文本）、YAML/TOML Frontmatter、CJK 友好强调、`==高亮==`、上/下标、Callout、脚注 `[^id]`、独立词库小仓库（`.pica-glossary/` + `[[term:...]]`）、原生安全行内 HTML（`<kbd>` / `<mark>` / `<u>` / `<details>` / `<sup>` / `<sub>`）与 HTML 实体解码——**零第三方 Markdown 解析器**。
- **原生富媒体组件与虚拟化大文档**：
  - **2D 交互式表格**：单元格内支持 `<br>`、链接、图片、上/下标、脚注、词条与数学公式悬浮预览，`Tab`/`Enter` 连续续行、跨格选区，以及列宽 / 不换行 / 显示合并持久化；
  - **RaTeX 数学公式**：行内 `$...$` 与块级 `$$...$$` 自动编号 `(1)/(2)`、兼容 `\tag{...}` 与就地悬浮实时预览；
  - **80 语言纯 Rust 代码高亮（`rune-highlights`）**：覆盖 211 个语言别名，零 Tree-sitter C 编译依赖，支持行号、自动换行与代码块折叠；
  - **原生矢量 Mermaid & 沙箱 SVG**：GPU 矢量缩放平移、系统字体感知 SVG 光栅化；
  - **纯 Rust `hayro` PDF 分屏阅读**：支持页码双向跳转（`[批注](slides.pdf#page=3)`），大文档自动切换 `El::virtual_rows` 虚拟化无极滚动。
- **离线纯 Rust 拼写与语法检查**：无损 CST 自动跳过代码块、公式与 URL，中文段落按英文比例（`<35%`）自动静默；通过只绘不重排的原生波浪下划线呈现，支持 `Mod+Z` 一键修复与持久化词典；macOS/Windows 复用原生 `rune::spell`，全平台内置零外部依赖 Apache-2.0 英语词库（13.4 万词）与确定性语法检查器，**零 MPL-2.0 依赖**。

### 3. 零侵入 Sidecar 批注与版面覆盖层
- **`.md` 原文逐字节零改动**：所有表格列宽 / 换行 / 折叠状态（`.pica-meta/`）与文档评论线程（`.pica-comments/`）全部以 64 分片 HLC Sidecar 存放，**原始 `.md` 的 SHA-256 始终保持 100% 不变**，不插入任何 HTML 注释或专有标记。
- **W3C `TextQuoteSelector` 文档评论**：正文经大幅修改后仍能自动重定位锚点；支持正文柔和下划线高亮、独立评论侧栏（新增、回复、解决、重开、删除）以及完整的 `pica comment` CLI 闭环。

### 4. 纯 CLI-First 单宿主控制面与 AI Agent 协作
Pica 坚定选择 **纯 CLI-First + Agent Skill（[`skills/pica/SKILL.md`](skills/pica/SKILL.md)）**，不内建繁重的常驻 MCP JSON-RPC 服务端——一套直觉清晰、可管道组合的 `pica` 命令即可无缝接入 Claude Code、Codex、Cursor、Gemini CLI、OpenCode、Aider 等任意终端 Agent。

- **单宿主常驻与离线无头自动回退**：`pica-desktop --background`（无窗口常驻）与 `--serve`（纯无头服务）复用同一宿主进程，暴露本地 `127.0.0.1` HTTP `/v1/*` + SSE 事件流与作用域 Token；桌面未运行时，文档读写、搜索、批注与导出自动回退至同一套 CST 引擎的无头磁盘模式（也可用 `--live` / `--headless` 显式指定）。
- **块指纹防漂移与风险优先审阅**：
  - `pica doc outline` 输出基于 CST 的块指纹（`#path~4char`），写操作携带 `--block-ref` 与 `--revision`，一旦内容变化立刻返回 `STALE_REF` 拒绝盲写；
  - 默认写入策略为 **`inline-review`**——Agent 修改进入实时内存，**未确认前绝不落盘**，编辑器内联展示「保留 / 撤销」动作条；同时支持 `read-only`、`review-required` 与 `auto-apply`，并在底部状态栏提供一键 **「Agent 只读安全锁」**；
  - 内置具名 Agent 溯源、多 Agent 并发冲突告警、风险分级审阅队列、自动失效的修订裁决、阅读进度追踪，以及纯 Markdown Artifact（`pica artifact`）的桌面历史 / 差异 / 一键恢复视图。
- **批量笔记导出与统一 `--dry-run --json`**：`pica export` 支持单文件与整库批量导出（目录 / Glob / Tag 过滤、草稿排除、跨笔记链接重写、自定义语法与词库优雅降级、便携媒体打包及 Pandoc/Typst 多格式转换）；所有变更型命令（`export`、`backup`、`plugins`、`comment`、`clean`、`doc edit-section`）均支持零副作用 `--dry-run --json` 预演检查。

### 5. 三层沙箱插件体系（零 WebView）
- **16 个内置官方插件**：覆盖备份、导出、发布、词库、飞书同步、拼写检查、数学、Mermaid、PDF 等核心能力，均可按需启停。
- **Layer 0 零代码命令包（`action.toml`）**：基于 `[when]` 条件显隐、直接 `argv` 调用（绝不经 Shell 拼接）、NUL 安全路径传参、JSONL 实时进度条、进程组超时熔断，默认禁用需用户显式开启。
- **Layer 1 沙箱 JS/TS 插件（`rune-psychoscript`）**：冷启动零开销的休眠纯 Rust 运行时，三原语事务桥接（`__pica` / `__print` / `__guide`，支持单步 `Mod+Z` 撤销与错误回滚）、`@rune/ui` 原生 GPU 热重载侧栏面板、`DecisionCard` + `SettleGuard` 内容哈希权限审批，以及 `{{secret:name}}` 域名白名单密钥代理。
- **单一契约源与真实示例**：[`plugin-contract.json`](crates/pica-workbench/plugin-contract.json) 自动生成 [`pica.d.ts`](crates/pica-workbench/pica.d.ts) 并受 CI 漂移检查保护；仓库内置两个 MIT 协议示例插件：[`heading-normalizer`](examples/plugins/heading-normalizer/) 与 [`doc-insights-panel`](examples/plugins/doc-insights-panel/)。

### 6. 纯净目录：统一媒体库、去重备份与发布
- **隐藏统一分类媒体库（`.pica-assets/`）**：图片、音频、视频与通用附件自动按类型归档至 `.pica-assets/{images,audio,video,files}/`，通过 `ledger.json` 以 SHA-256 去重与唯一溯源；支持一键并行收纳旧目录散落媒体、孤立媒体清理（`pica media gc`）与空目录/孤立 Sidecar 清理（`pica clean`）。
- **嵌入式去重备份（`pica-sync`）**：内容寻址增量快照，默认本地高速备份，同时支持 S3 / R2 / OSS / MinIO / WebDAV 与可选端到端加密（配套 `pica backup` CLI）。
- **静态站与外部同步**：内置纯 Rust 静态站生成与 GitHub Pages 发布（`pica export-site` / `pica publish-site`），以及飞书云文档三方合并同步（`pica-lark`）。

---

## CLI 速览

```bash
# 查看本地版本，或主动查询 GitHub 稳定版
pica --version
pica update --json

# 1. 启动无窗口常驻宿主、检查状态或订阅实时事件流
pica-desktop --background
pica status --json
pica watch --workspace /path/to/notes --json

# 2. 按 CST 大纲块指纹读取图文，并以 --dry-run 预演原子章节修改
pica doc outline notes/design.md --workspace /path/to/notes --json
pica doc read notes/design.md --multimodal --workspace /path/to/notes --json
pica doc edit-section notes/design.md \
  --revision 1 \
  --block-ref "#architecture~a1b2" \
  --op replace \
  --dry-run --json \
  --workspace /path/to/notes <<'EOF'
更新后的章节内容，完整保留其余部分的原始格式与换行。
EOF

# 3. 零侵入添加 / 查看 W3C TextQuoteSelector 文档评论（不改动 .md 原文）
pica comment add notes/design.md \
  --exact "单宿主架构" \
  --body "这里补充一下 --serve 与 --background 的区别" \
  --dry-run --json --workspace /path/to/notes
pica comment list notes/design.md --workspace /path/to/notes --json

# 4. 批量便携导出、备份、孤立资源与空目录清理（均支持 --dry-run --json）
pica export --all --to markdown --portable --exclude-drafts \
  --output-dir /tmp/pica-export --workspace /path/to/notes --dry-run --json
pica export notes/design.md --to pdf -o dist/design.pdf --workspace /path/to/notes
pica backup --workspace /path/to/notes --dry-run --json run
pica clean --workspace /path/to/notes --dry-run --json
```

完整 CLI 协议与 AI Agent 接入指南见 [`skills/pica/SKILL.md`](skills/pica/SKILL.md)。

---

## 整体架构：一份文本真相，19 个严格单向分层的 Crate

```text
用户键盘 / 鼠标 / IME / 触控板              AI Agent / 终端脚本（pica CLI + Skill）
            │                                              │
            ▼                                              ▼
    pica-editor 命令层                         pica-cli → pica-ipc（本地 Socket / HTTP / 无头回退）
      → 原子 Transaction(User)                   → pica-mcp 语义内核 → Transaction(Agent)
            │                                              │
            └───────────────────────┬──────────────────────┘
                                    ▼
      pica-workspace（单实例 DocumentRegistry / 文件树 / 全文搜索 / 双链 / 词库 / Sidecar / 媒体库）
                                    │
         ┌──────────────────────────┼──────────────────────────┐
         ▼                          ▼                          ▼
   核心文本与语法               零 UI 应用核心               外部能力与存储
 - pica-buffer (Rope/Undo)   - pica-workbench            - pica-export (批量 CST / Pandoc / Typst)
 - pica-markdown (无损 CST)    (标签/分屏/历史/审阅/      - pica-publish + pica-git + pica-github
 - pica-editor (会话/投影)      16 官方插件/Layer 0-1     - pica-sync (本地/S3/WebDAV 去重备份)
 - pica-settings (样式/语法)    动作注册/快捷键/i18n)     - pica-lark / pica-pdf / pica-media
                                    │
                                    ▼
              pica-ui + pica-desktop（唯一 Rune GPU 桌面宿主 & --background/--serve 单宿主）
              启动器 / 随手记 / 样式工坊 / 评论侧栏 / 虚拟化正文 / 异步富媒体 Islands / 沙箱插件面板
```

> 注：`crates/pica-mcp` 为内部语义与事务内核（历史上因语义工具抽象得名），不包含任何对外 MCP JSON-RPC 服务端。

### 机械化工程守卫

所有架构红线均在 CI（[`.github/workflows/ci.yml`](.github/workflows/ci.yml)）与本地 [`./scripts/check.sh`](scripts/check.sh) 中自动强制执行：

- **零 `unsafe`**：Workspace 全局启用 `unsafe_code = "forbid"`，并警告 `unwrap_used` / `expect_used` / `panic` / `dbg_macro`。
- **单向依赖边界**：[`scripts/check-boundaries.sh`](scripts/check-boundaries.sh) 强制检验 19 个 Crate 的严格 DAG、**零 GPUI**、**零 MPL-2.0**、**零第三方 Markdown 解析器**，且仅 `pica-ui` 与 `pica-desktop` 允许链接 Rune。
- **插件契约防漂移**：[`scripts/check-plugin-contract.py`](scripts/check-plugin-contract.py) 校验 `plugin-contract.json` 与 `pica.d.ts` 严格同步。
- **模块化文件预算与双语门禁**：[`scripts/check-file-budget.py`](scripts/check-file-budget.py) 防止单文件膨胀与巨型内联测试，自动化测试双向校验 `en` / `zh-CN` 全部 i18n 键。

---

## 快速开始

最低支持 Rust 版本（MSRV）为 **1.99.1**（见 [`Cargo.toml`](Cargo.toml)，如需升级请执行 `rustup update stable`）。

```bash
git clone https://github.com/cyber-fishing/pica.git
cd pica

# 构建桌面端与 CLI
cargo build --locked -p pica-desktop -p pica-cli

# 启动桌面端（不带参数进入紧凑启动器；也可直接打开文件夹或单个 .md 文件）
./target/debug/pica-desktop
./target/debug/pica-desktop /path/to/notes
./target/debug/pica-desktop /path/to/single-note.md

# 或以无窗口常驻 / 纯无头控制面运行
./target/debug/pica-desktop --background
./target/debug/pica-desktop --serve /path/to/notes
```

提交改动前，运行完整本地验证门禁与 GPU 视觉回归检查：

```bash
./scripts/check.sh
python3 scripts/pica-visual-check.py --build
```

---

## 文档导航

| 文档 | 内容 |
| --- | --- |
| [技术设计总索引](docs/README.md) | 架构铁律、19-Crate 依赖分层与文档阅读顺序 |
| [系统架构设计](docs/architecture.zh-CN.md) | 核心引擎、零 UI 工作台、Rune 宿主、媒体库、备份与 CLI 控制面 |
| [架构治理与红线](docs/architecture-governance.zh-CN.md) | 依赖边界、文件预算与机械门禁规范 |
| [核心契约与性能基线](docs/core-contract.zh-CN.md) | 核心不变量、实测性能数据与内存约束 |
| [能力状态清单](docs/feature-status.zh-CN.md) | 全部能力的逐项核对清单 |
| [Markdown 增量语法前端](docs/markdown-frontend.zh-CN.md) | 无损 Green/Red CST、扩展方言与诊断引擎 |
| [CLI 控制面与语义内核](docs/mcp-server.zh-CN.md) | 本地控制面协议、审阅策略与 [Agent CLI Skill](skills/pica/SKILL.md) |
| [统一媒体库与去重备份](docs/managed-assets.zh-CN.md) | `.pica-assets/` 分类收纳、`ledger.json` 溯源与 `pica-sync` |
| [插件体系设计与示例](docs/plugin-architecture-design.zh-CN.md) | 16 官方插件、Layer 0 `action.toml`、Layer 1 `rune-psychoscript` 与 [示例插件](examples/plugins/) |
| [桌面端构建与发布](docs/desktop-release.zh-CN.md) | macOS / Windows / Linux 打包与 Tag 自动发布流程 |
| [参与开发与协作指南](CONTRIBUTING.md) | 贡献规范、验证矩阵与 PR 流程 |

---

## 开源协议

- **主仓库代码**：采用 [Apache License 2.0](LICENSE) 开源（第三方声明见 [NOTICE](NOTICE)）。
- **插件契约与示例**：[`examples/plugins/`](examples/plugins/)、[`plugin-contract.json`](crates/pica-workbench/plugin-contract.json) 与 [`pica.d.ts`](crates/pica-workbench/pica.d.ts) 额外采用 [MIT License](examples/plugins/LICENSE)，方便插件作者自由复制、修改并以任意协议发布第三方插件。

---

<div align="center">
  <sub>隶属 <a href="https://github.com/cyber-fishing"><strong>cyber-fishing</strong></a> —— <em>Vibe coding is just cyber fishing. Some catches are gems, some are old boots, some get abandoned halfway — who cares, we're just fishing.</em></sub>
</div>
