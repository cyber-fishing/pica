<div align="center">
  <img src="docs/assets/pica.svg" alt="Pica logo" width="104" height="104">

  <h1>Pica</h1>

  <p><strong>本地 Markdown，原生速度，可审阅的 AI 协作。</strong></p>
  <p>用 Rust 与 Rune 构建的原生 GPU Markdown 知识工作台，<br>也是 AI Agent 安全读写本地笔记的 CLI-First 控制面。</p>
  <p><em>A local-first Markdown knowledge workbench with native GPU rendering,<br>lossless parsing, and reviewable AI-agent edits — no Electron, Tauri, or WebView.</em></p>

  <p>
    <a href="https://github.com/cyber-fishing/pica/releases"><img src="https://img.shields.io/badge/version-1.1.1-6f42c1" alt="Version 1.1.1"></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-blue" alt="Apache-2.0 license"></a>
    <a href="crates/pica-markdown/tests/spec_html.rs"><img src="https://img.shields.io/badge/CommonMark-652%2F652-success" alt="CommonMark 652/652"></a>
    <a href="Cargo.toml"><img src="https://img.shields.io/badge/unsafe__code-forbid-success" alt="unsafe code forbidden"></a>
  </p>

  <p>
    <a href="https://cyber-fishing.github.io/pica/">中文文档</a> ·
    <a href="https://cyber-fishing.github.io/pica/en/">English Docs</a> ·
    <a href="#快速开始">快速开始</a> ·
    <a href="docs/desktop-release.zh-CN.md">安装说明</a> ·
    <a href="docs/feature-status.zh-CN.md">能力状态</a> ·
    <a href="skills/pica/SKILL.md">Agent Skill</a> ·
    <a href="CONTRIBUTING.md">参与开发</a>
  </p>
</div>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/workbench-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="docs/assets/workbench-light.png">
  <img alt="Pica 工作台：Markdown 实时预览、图片、表格与上下文操作" src="docs/assets/workbench-light.png">
</picture>

## 你的笔记，始终归你所有

Pica 直接打开本地文件夹，不要求把笔记导入私有数据库。文档始终是普通的 `.md` 文件，可以用其他编辑器打开，也可以交给 Git 或你已有的备份工具管理。核心编辑、搜索与本地备份均可离线使用；更新检查、站点发布和云同步只在显式使用时联网。

在这层简单的文件模型之下，Pica 用不可变 Copy-on-Write `Rope` 保存唯一文本真相，用同一套无损增量 Green/Red CST 驱动编辑、预览、搜索、导出和 Agent 工具。保存时保留 CRLF/LF、BOM 与未触碰的原始字节，不让编辑器悄悄重写整篇笔记。

## 核心体验

- **轻快的工作台**：键盘优先启动器、随手记收件箱、单文件模式、文件树、`⌘P` 统一快速打开与全文搜索（`全部 / 文件与标题 / 全文内容`）、交互式上手活文档（`Pica-Starter-Guide.md`）、多标签与最多 4 窗格分屏；同一文档跨窗格共享正文和撤销历史。
- **三种视图，一份文档**：在 `源码`、`实时预览`、`只读` 之间切换，Live 与 Reading 垂直排版 1:1 零跳变且只读保留折叠，配合统一纯排版引擎、零抖动左侧源行号轨（`关闭 / 静谧跟随 / 极淡常驻`，点击复制 `file:line`）与标题徽标模式、可配置输入法与大写锁定指示器（`关闭 / 切换时 / 始终`，`光标旁 / 角落`）、查找替换、智能成对输入、IME 保护、本地历史与外部修改冲突对比。
- **完整而开放的 Markdown**：CommonMark 652/652、GFM、Frontmatter、2D 表格、RaTeX 数学、Mermaid、代码高亮、脚注、词库、本地媒体与 PDF 阅读；Syntax Studio 可视化管理内置 `:::fold` / `:::proof` 覆写与重置、`.pica-syntax.toml` 与 `.pica-lang.toml` 编译器及 `TypesetDocument` 统一 IR；内置多核并行缓存诊断（22 条规则 + `diagnostics.register`）与 Level 1 / Level 2 建设性格式化。
- **零侵入批注与版面状态**：评论锚点和表格布局分别存入 `.pica-comments/` 与 `.pica-meta/`，不向 `.md` 原文插入私有标记；W3C `TextQuoteSelector` 帮助评论在正文修改后重新定位。
- **可扩展，但不引入浏览器**：18 个官方插件可按需启停并支持 `pica plugins doctor` 健康体检（含默认关闭的「AI 发布模板与提示词」）；独立重构后的任务中心 Tab 支持快捷筛选、安静分组与多任务聚合胶囊；第三方扩展支持声明式 TOML 包和沙箱 JS/TS 插件，原生渲染、三态高危权限审批、资源限制、超时熔断与热重载一应俱全。
- **从整理到发布**：统一媒体库 `.pica-assets/`、内容寻址去重备份、本地/S3/WebDAV 同步、便携 Markdown、多格式文档导出、静态站点发布与可选飞书同步。

完整功能边界和尚未覆盖的场景见[能力状态清单](docs/feature-status.zh-CN.md)，不把规划中的能力写成既成事实。

## 为 AI Agent 而生，也由你最终确认

Pica 不要求 Agent 模拟键盘操作。`pica` CLI 通过本地 IPC 连接正在运行的桌面端；桌面未运行时，文档读写、搜索和导出可回退到同一 CST 引擎的无头模式。任何终端 Agent 运行 `pica skill` 即可读取绑定当前版本的完整 `SKILL.md`（`pica --help` 内置引导，`pica skill --expect-version <版本>` 可做版本一致性校验）。

- **先读后写**：大纲、章节、多模态内容、结构化搜索和反向链接都有机器可读的 JSON 输出。
- **拒绝盲写**：写入携带文档 revision，配合路径沙箱；支持 `--dry-run` 预演与过期修改冲突检测。
- **统一审阅体验与零残影渲染**：单一紧凑顶部审阅栏与变更清单下拉，按变更比例与块类型自适应渲染 Diff（`文中修订 | 对照 | 终稿预览`），支持流式键盘操作（`Alt+↑/↓/↵/⌫`）、人工编辑自动接管与只读模式审阅；`inline-review` 默认将修改留在实时内存中，接受前不写盘；`InlineReview` 与 `AutoApply` 均支持多 Agent 三方 CoW 自动合并；单调 `stable_id` 与异步合并提交消除大规模编辑残影与卡顿。
- **全链路校验门禁与可视化 Co-Pilot**：`pica verify` 与 `pica doc apply --format-touched --verify` 在写盘或入审前拦截错误与格式漂移；`pica skill --expect-version 1.1.0 --json` 强校验 Skill 与二进制版本一致性；`pica ui targets / spotlight / act` 支持安全受控的界面引导。
- **全过程可追溯**：记录 Agent 身份与任务来源，支持事件流、审阅队列、零侵入评论，以及带版本历史的纯 Markdown Artifact 发布。

```bash
WS=/path/to/notes

# 校验已安装 CLI 与缓存 Skill 版本一致（不一致立即非零退出）
pica skill --expect-version 1.1.0 --json

# 确认目标工作区与桌面连接状态
pica status --workspace "$WS" --json

# 读取结构和图文内容；--live 包含桌面中尚未保存的修改
pica doc outline notes/design.md --live --workspace "$WS" --json
pica doc read notes/design.md --multimodal --live --workspace "$WS" --json

# 统一校验门禁（Markdown + Lint + LaTeX + Mermaid + 链接 + 格式）
pica verify notes/design.md --live --workspace "$WS" --json

# 发现可引导的规范 UI 控件（Co-Pilot）
pica ui targets --live --workspace "$WS" --json

# 使用读取结果中的真实 revision 与 section；先预演，不写文件
pica doc edit-section notes/design.md \
  --revision 42 \
  --section architecture \
  --op replace \
  --stdin \
  --client my-agent \
  --mode inline-review \
  --live --workspace "$WS" --dry-run --json <<'EOF'
更新后的章节内容。
EOF

# 核对预演结果后，去掉 --dry-run 执行；随后在桌面中审阅
pica ui changes --live --workspace "$WS" --json
```

> 示例中的 revision `42` 和 section `architecture` 只是占位符。请使用刚读取到的真实值，不要复用旧修订号。需要只分析磁盘文件时可改用 `--headless`；处理实时编辑上下文时不要静默回退。

更多批注、词库、导出、备份和插件命令见[完整命令参考](skills/pica/references/commands.md)。

## 快速开始

### 预编译包

Pica 的打包流程支持 macOS（Apple 芯片 / Intel）、Windows x64（MSI / ZIP）和 Linux x86_64（DEB / tar.gz）。安装包包含桌面应用、`pica` CLI 与离线导出运行时。

**macOS 零成本安装 / 原地更新**（自动校验 SHA-256、识别 Apple Silicon / Intel、安装桌面应用与 `pica` CLI，免 Gatekeeper 弹窗）：

```bash
# 方式一：Homebrew Cask（推荐，安装与升级一步到位）
brew install --cask cyber-fishing/tap/pica
# 后续升级：brew upgrade --cask pica

# 方式二：零依赖终端一键脚本
curl -fsSL https://cyber-fishing.github.io/pica/install-macos.sh | bash
```

前往 [Releases](https://github.com/cyber-fishing/pica/releases) 查看全平台安装包；完整文档与安装排障见 [Pica 文档站](https://cyber-fishing.github.io/pica/) 与[桌面端安装指南](docs/desktop-release.zh-CN.md)。

### 从源码构建

需要 Rust **1.99.1** 或更新版本。

```bash
git clone https://github.com/cyber-fishing/pica.git
cd pica
cargo build --locked --release -p pica-desktop -p pica-cli

# 无参数：启动器；目录：工作区；文件：单文件模式
./target/release/pica-desktop
./target/release/pica-desktop /path/to/notes
./target/release/pica-desktop /path/to/note.md

# CLI 与无窗口宿主
./target/release/pica status --json
./target/release/pica-desktop --background
```

## 一套引擎，而不是五套实现

Pica 的 19 个 Workspace Crate 保持严格单向依赖。首页只保留最重要的边界：

| 层 | 模块 | 职责 |
| --- | --- | --- |
| 文本与语法 | `pica-buffer` · `pica-markdown` · `pica-editor` | Rope、事务与撤销、无损增量 CST、文档会话与视图投影 |
| 工作区与输出 | `pica-workspace` · `pica-export` · `pica-sync` | 文件与索引、媒体库、导出、发布和内容寻址备份 |
| 应用核心 | `pica-workbench` | 标签、分屏、历史、任务、动作、i18n 与 18 个官方插件；零 UI 框架依赖 |
| Agent 控制面 | `pica-cli` · `pica-ipc` · `pica-mcp` | CLI、进程间通信与语义事务；`pica-mcp` 不是对外 MCP JSON-RPC 服务端 |
| 原生桌面 | `pica-ui` · `pica-desktop` | 唯一的 Rune GPU 宿主，直接渲染文档与异步富媒体组件 |

架构约束由测试和脚本机械守护：全 Workspace 禁止 `unsafe`，禁止第二套 Markdown 解析器，增量解析必须与全量解析等价，仅桌面层允许链接 Rune。性能实测与当前未达标项公开记录在[核心契约](docs/core-contract.zh-CN.md)和[内存基线](docs/memory-baseline.zh-CN.md)。

## 文档导航

| 我想了解… | 文档 |
| --- | --- |
| 当前有哪些能力、哪些仍有限制 | [能力状态清单](docs/feature-status.zh-CN.md) · [v1.1.0 发布说明](docs/releases/v1.1.0.md) |
| 整体设计与 19-Crate 依赖边界 | [技术设计索引](docs/README.md) · [系统架构](docs/architecture.zh-CN.md) |
| 无损 CST、核心语法覆盖清单与诊断 | [Markdown 前端](docs/markdown-frontend.zh-CN.md) · [核心语法覆盖清单](docs/covered-grammar-manifest.zh-CN.md) |
| 如何接入终端 Agent | [Pica Skill](skills/pica/SKILL.md) · [命令参考](skills/pica/references/commands.md) |
| 规范 UI 控件矩阵与自动化审计 | [规范 UI 控件矩阵](docs/ui-action-matrix.zh-CN.md) · [UI 审计指南](docs/ui-audit.zh-CN.md) |
| 插件协议与安全边界 | [插件体系](docs/plugin-system.zh-CN.md) · [架构设计](docs/plugin-architecture-design.zh-CN.md) · [示例插件](examples/plugins/) |
| 媒体库、备份与同步 | [统一媒体与备份设计](docs/managed-assets.zh-CN.md) |
| 构建、测试与贡献流程 | [参与开发](CONTRIBUTING.md) |

## 开源协议

- 主仓库采用 [Apache License 2.0](LICENSE)，第三方声明见 [NOTICE](NOTICE)。
- [插件示例](examples/plugins/)、[插件契约](crates/pica-workbench/plugin-contract.json)与 [TypeScript 定义](crates/pica-workbench/pica.d.ts)采用 [MIT License](examples/plugins/LICENSE)，便于自由构建和发布第三方插件。

---

<div align="center">
  <sub>由 <a href="https://github.com/cyber-fishing">cyber-fishing</a> 构建。笔记留在本地，想法抵达更远的地方。</sub>
</div>
