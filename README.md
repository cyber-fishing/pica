<div align="center">
  <img src="docs/assets/pica.svg" alt="Pica 图标" width="116" height="116">

  # Pica

  **纯本地、原生高速的 Markdown 笔记工作台，也是 AI Agent 可靠的写作接口。**

  Rust · Rune GPU 原生桌面 · 纯本地 `.md` 文件 · CLI-First 控制面
</div>

Pica 是一个完全用 Rust 与 **Rune GPU 原生界面引擎** 构建的桌面 Markdown 工作台，不使用 Electron、Tauri、WebView 或浏览器内核。你的每一篇笔记始终是本地文件夹里的普通 `.md` 文件，无需导入私有数据库，也随时可被其他工具打开和同步。

无论是你在键盘上写作、整理图文资料，还是让外部 AI Agent 读写与审阅文档，Pica 都让所有入口共享同一份不可变 `Rope` 文本真相和同一套无损增量 Markdown 语法树（`pica-markdown`）。

---

## 核心理念与产品特性

### 1. 轻快、克制的原生写作体验
- **键盘优先的紧凑启动器**：启动即弹出 `560×500` 居中启动小窗，直接按 `↑ / ↓` 和 `Enter`（或输入关键词实时筛选、`⌘1–9 / Ctrl+1–9` 直达）即可一秒进入：
  - **新建随手记**：立刻进入空白笔记开写，稍后可一键连图带文移入任意工作区；
  - **打开工作区 / 最近项目**：快速切回常用笔记库；
  - **单文件模式**：独立打开任意散落 `.md` 文件，绝不在宿主目录生成缓存或隐藏文件夹。
- **三模态编辑**：顶部单一控件在 **`源码`**（带行号）、**`实时预览`**（定界符智能折叠）与 **`只读`**（锁定防误触、保留选区与词条查看）之间切换。
- **按粒度分层的通知与任务反馈**：严格遵循「唯一信息源」原则——瞬时完成动作（保存、格式化、导出完成、复制等）在**屏幕中上方磨砂胶囊**轻轻提示后自动消失；**屏幕右下角**只保留长耗时后台任务的实时进度条与需要处理的警告/错误；**紧凑型任务中心**明确标注每条任务的执行方（`核心 / 格式化 / 导出 / 发布 / 备份 / 媒体库 / 飞书 / Agent`），查看完毕后关闭即自动清理。
- **可定制的防重叠排版引擎与样式工坊**：在设置与侧边栏「样式工坊」中，可实时预览并自定义 17 种 Markdown 语法块与行内元素的字体、配色、字号、边框与间距（内置 5 套非绿色预设，支持 `#RRGGBB` 色彩、TOML 导入导出与 `pica style` 命令行热重载）；统一排版引擎 `DocumentStyleSheet` 自动核算行高与边距，配合自动化布局审计避免重叠和裁切。

### 2. 忠实于 Markdown，同时支持丰富的知识元素
- **唯一无损增量语法前端（`pica-markdown`）**：完整通过 CommonMark 0.31.2 全部 652 项官方规范测试，内置 GFM（表格、删除线、任务列表、自动链接）与 Pica 扩展（YAML/TOML Frontmatter、CJK 友好强调、`==高亮==`、上/下标、Callout、脚注 `[^id]` 与名词解释 `*[术语]: 释义` 悬停卡片）。落盘时逐字节保留原始换行（CRLF/LF）、BOM 与未触碰空白。
- **原生富内容组件与大文档虚拟化**：
  - 交互式 2D 表格（单元格内支持数学公式与脚注、`Tab`/`Enter` 连续编辑）；
  - RaTeX 行内/块级数学公式（独立公式自动编号 `(1)/(2)`、兼容 `\tag{...}`、实时编辑悬浮预览）；
  - 原生 GPU 矢量 Mermaid 流程图（支持缩放与平移）、Tree-sitter 围栏代码高亮与行号；
  - 纯 Rust `hayro` PDF 分屏阅读，支持页码跳转链接（`[批注](slides.pdf#page=3)`）；
  - 大文档自动切换 `El::virtual_rows` 虚拟化连续滚动，配合超长单块安全阀与异步渲染合并保持流畅。

### 3. 纯净的笔记目录：统一媒体库与嵌入式去重备份
- **隐藏统一分类媒体库（`.pica-assets/`）**：插入的图片、音频与视频自动按类型收纳至 `.pica-assets/{images,audio,video}/`，并通过 `ledger.json` 以 SHA-256 去重和唯一溯源，笔记文件夹里只留下干净的 `.md` 文档。支持：
  - 一键并行收纳旧目录中散落的媒体并无损改写链接（支持 `Mod+Z` 撤销，自动清理旧 `assets/` 目录）；
  - 基于无损 CST 检测孤立媒体并定期/一键清理、工作区空文件夹一键清理（`pica clean`）；
  - 导出为标准便携 Markdown 时，可按指定目录打包引用媒体并自动重写相对路径或发布 URL（无需 Pandoc）。
- **嵌入式去重本地/云端备份（`pica-sync`，取代旧 Git 面板）**：不再在写作界面暴露繁琐的 Git 面板。默认启用内置内容寻址去重备份（默认备份至 `Documents/Pica Backups/<工作区名>`，支持一键备份、定时静默快照与历史还原，也可随时接入 S3 / R2 / OSS / MinIO 或 WebDAV）；发布静态站点与 GitHub Docs 时在内部自动调用 Git 机制。
- **为意外留好后路**：原子写盘、外部变更监听与三方冲突对比、按工作区隔离存放在用户数据目录的本地历史时间线与词级对比恢复、多标签/分屏会话恢复、原生系统菜单栏托盘与中英文双语界面。

### 4. CLI-First 控制面与 AI Agent 协作
我们认为相比繁重的常驻 MCP 桥接，**一套简洁的命令行工具（`pica`）+ 一份清晰的 Agent Skill（[`skills/pica/SKILL.md`](skills/pica/SKILL.md)）** 更直接、更易组合。

- **Live-First，离线自动回退**：桌面端运行时，`pica` 通过当前用户本地 Unix Socket（`pica-ipc`）直接操控运行中的内存 `Rope`、Undo 栈、编辑选区与审阅界面；桌面未运行时，文档与检索命令自动回退到同一套 CST 引擎的无头磁盘模式（也可用 `--live` / `--headless` 强制指定）。
- **默认行内审阅，受控而非盲写**：桌面端默认写入模式为 **`inline-review`**——Agent 的修改直接进入实时内存、**未确认前不改磁盘**，并在编辑器中展示紧凑的行内「保留 / 撤销」操作条，支持连续几十次编辑不产生过期链；同时支持 `read-only`、`review-required`（进入审阅队列）与 `auto-apply` 模式，全部写命令强制 `--revision` 乐观锁与工作区路径沙箱。
- **按原文顺序的多模态阅读与结构化检索**：`pica doc read --multimodal` 严格按原文顺序返回文本、图片（含尺寸/MIME 与可选内嵌）、公式与表格片段，让模型读图读文不错位。

```bash
# 1. 查看桌面状态、当前激活文档与待审阅变更
pica status --json
pica ui context --workspace /path/to/notes --json

# 2. 按原文顺序读取图文内容与 revision，再精准修改指定章节
pica doc outline notes/design.md --workspace /path/to/notes --json
pica doc read notes/design.md --multimodal --workspace /path/to/notes --json
pica doc edit-section notes/design.md \
  --revision 1 \
  --section architecture \
  --op replace \
  --client "agent" \
  --workspace /path/to/notes --json <<'EOF'
更新后的章节内容，完整保留文档其余部分的原始格式与换行。
EOF

# 3. 实时查看/调整样式（写入 settings.toml 并即时热重载桌面）
pica style presets --json
pica style set strong.color "#E5A93C" --json

# 4. 备份、媒体收纳清理、空目录清理、检查、格式化与导出
pica backup status --workspace /path/to/notes --json
pica media collect --workspace /path/to/notes --json
pica clean --workspace /path/to/notes --dry-run --format json
pica check --workspace /path/to/notes --format json
pica format --workspace /path/to/notes --write note.md
pica export note.md --to markdown --portable --assets-dir ./export-assets -o dist/note.md
pica export note.md --to pdf -o dist/note.pdf
pica export-site --workspace /path/to/notes -o dist/site
```

---

## 整体架构：一份文本真相，20 个严格单向分层的 Crate

```text
用户键盘 / 鼠标 / IME / 触控板             AI Agent / 终端脚本（pica CLI + Skill）
            │                                             │
            ▼                                             ▼
    pica-editor 命令层                        pica-cli → pica-ipc（本地 IPC / 无头回退）
      → 原子 Transaction(User)                  → pica-mcp 语义内核 → Transaction(Agent)
            │                                             │
            └──────────────────────┬──────────────────────┘
                                   ▼
         pica-workspace（单实例 DocumentRegistry / 文件树 / 全文搜索 / 双链 / 媒体库 / 原子落盘）
                                   │
         ┌─────────────────────────┼─────────────────────────┐
         ▼                         ▼                         ▼
    核心文本与语法              无 UI 应用核心               外部能力与存储
  - pica-buffer (Rope/Undo)  - pica-workbench            - pica-export (CST→Pandoc/Typst)
  - pica-markdown (无损CST)    (标签/分屏/任务/16官方插件/  - pica-publish + pica-git + pica-github
  - pica-editor (会话/投影)     动作注册/快捷键/i18n)      - pica-sync (内容寻址本地/S3/WebDAV备份)
                                   │                     - pica-lark (飞书同步) / pica-pdf / pica-media
                                   ▼
             pica-ui + pica-desktop（唯一 Rune GPU 桌面宿主）
             启动器 / 三层壳层 / DocumentStyleSheet / 虚拟化正文 / 异步富媒体 Islands
```

- **编译期边界强制守护**：整个 Workspace（19 个 Crate）强制 `unsafe_code = "forbid"`，禁止任何 GPUI 依赖、MPL-2.0 依赖与第三方 Markdown 解析器，只有 `pica-ui` 与 `pica-desktop` 允许链接 Rune；核心与 `pica-workbench` 完全无 UI 依赖、可纯 Rust 无头测试。以上全部由 [`scripts/check-boundaries.sh`](scripts/check-boundaries.sh) 自动检验。

---

## 快速开始

最低支持 Rust 版本（MSRV）为 **1.99.1**（见 [`Cargo.toml`](Cargo.toml)）。

```bash
git clone https://github.com/cyber-fishing/pica.git
cd pica

# 构建桌面端与 CLI
cargo build --locked -p pica-desktop -p pica-cli

# 直接运行（不带参数进入紧凑启动器；也可直接传文件夹或单个 .md 文件路径）
./target/debug/pica-desktop
./target/debug/pica-desktop /path/to/notes
./target/debug/pica-desktop /path/to/single-note.md
```

提交改动前，运行完整验证门禁与 8 场景 GPU 视觉/性能回归测试：

```bash
./scripts/check.sh
python3 scripts/pica-visual-check.py --build
```

---

## 当前演进路线图

Pica 正在按以下公开 Issue 持续迭代（详见 [能力状态清单](docs/feature-status.zh-CN.md)）：

- **性能与内存专项**（[#419](https://github.com/cyber-fishing/pica/issues/419)）：对照 `quiet-md` 建立 10 万 / 100 万字与真机内存基准，压缩 CST 内存（目标 ≤ 4 B/char）、共享公式字体、建立全进程缓存上限与后台 Mermaid 渲染。
- **CLI 常驻服务与 AI 协作升级**（[#420](https://github.com/cyber-fishing/pica/issues/420)）：独立 `pica daemon`、Windows IPC 管道、统一 `--dry-run`/`--json`、`pica watch` 与已有标签复用辅助。
- **深度释放 Rune 框架能力**（[#421](https://github.com/cyber-fishing/pica/issues/421)）：`Tracked`/`region` 局部刷新、`prewarm_gpu`/`on_ready`、PDF 可选复制文字层（`positioned_text`）、80 语言纯 Rust 高亮（`rune-highlights`）与原生系统材质/打印/浮窗。
- **第三方插件体系**（[#422](https://github.com/cyber-fishing/pica/issues/422)）：4 项可量化插件指标、后台隔离与超时熔断，以及「零代码配置包 + `rune-psychoscript` 声明式 UI 沙箱（无 WebView）+ 外部 CLI」三层协议。
- **用户自定义语法与排版块**（[#423](https://github.com/cyber-fishing/pica/issues/423)）：线性时间自定义语法规则、保存前冲突检查器、自定义块盒模型属性与导出可读转换。
- **独立词库与名词解释机制**（[#424](https://github.com/cyber-fishing/pica/issues/424)）：本地词条小仓库、一键收录记笔记与 `pica glossary` 日报联动。
- **Markdown Artifact 发布与提示词注入**（[#425](https://github.com/cyber-fishing/pica/issues/425)）：在设置里管理 AI 输出规范与提示词模板，经 `pica prompt` 注入并用 `pica artifact publish` 发布和对比修订版本。

---

## 文档导航

- [技术设计总索引](docs/README.md)：架构铁律、19-Crate 关系与文档阅读顺序。
- [系统架构设计](docs/architecture.zh-CN.md)：核心引擎、无 UI 工作台、Rune 桌面宿主、媒体库、备份与 CLI 控制面完整说明。
- [核心契约与性能基线](docs/core-contract.zh-CN.md)：核心范围、不变量、实测数据与已知缺口。
- [能力状态清单](docs/feature-status.zh-CN.md)：每项功能的当前状态（已实装 / 部分实装 / 规划中）。
- [Markdown 增量语法前端](docs/markdown-frontend.zh-CN.md)：无损 Green/Red CST、方言与诊断设计。
- [工作区、CLI 控制面与 AI 语义内核](docs/mcp-server.zh-CN.md) 与 [Agent CLI Skill](skills/pica/SKILL.md)。
- [统一媒体库与嵌入式备份设计](docs/managed-assets.zh-CN.md)：`.pica-assets` 分类收纳、`ledger.json` 溯源与 `pica-sync`。
- [官方插件与第三方插件规划](docs/plugin-system.zh-CN.md)：16 个内置插件机制与下一代沙箱插件设计。
- [参与开发与协作指南](CONTRIBUTING.md)：依赖边界红线、改动检查矩阵与提交流程。

## 许可

- **主仓库代码**：采用 [Apache License 2.0](LICENSE) 开源（第三方声明见 [NOTICE](NOTICE)）。
- **插件契约与示例**：[`examples/plugins/`](examples/plugins/)、[`plugin-contract.json`](crates/pica-workbench/plugin-contract.json) 与 [`pica.d.ts`](crates/pica-workbench/pica.d.ts) 额外提供 [MIT License](examples/plugins/LICENSE)，方便第三方插件作者自由复制、修改与以任意协议发布插件。

> 隶属 [**cyber-fishing**](https://github.com/cyber-fishing) —— *Vibe coding is the new fishing.*
