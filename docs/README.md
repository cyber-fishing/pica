# Pica 技术设计文档

本目录定义 **Pica 原生 Markdown 工作台的架构设计与核心规范**，所有代码实现与评审均以本目录为唯一技术蓝图。

文档中的“必须”“不得”为强架构约束，“可以”表示允许替换的实现策略。

## 核心架构一览

Pica 定位为 **轻量原生 Markdown 笔记工作台 + AI-Native 编辑内核**，采用 **Buffer-First + 增量无损 Green/Red CST + 无 UI 依赖的 `pica-workbench` 核心 + 纯 Rune 桌面宿主（`pica-rune-ui`）+ CLI-First 本地 IPC 控制面（`pica-cli` / `pica-ipc` / `pica-mcp`）** 架构：

```text
User Input / Key / Pointer / IME / Chrome      AI Agents & Scripts (CLI / Skill)
        │                                               │
        ▼                                               ▼
Pure Command Layer (pica-editor)           pica-cli → pica-ipc (Unix Socket)
  → atomic Transaction(origin: User)         → pica-mcp Live / Headless Engine
        │                                    → atomic Transaction(origin: Agent)
        └───────────────────────┬───────────────────────┘
                                ▼
WorkspaceSession & DocumentRegistry (pica-workspace, 单实例共享)
  ├─ 文件夹工作区 / .gitignore 文件树 / 全局跨文件搜索 / 反向链接索引
  └─ DocumentSession (文档级共享真相，CoW 结构共享，支持多分屏共享)
       ├─ Rope + BufferMetadata (UTF-8 / UTF-16 / Line / Anchor / CRLF)
       ├─ UndoHistory (O(1) CoW Rope 快照 + saved_revision 精确脏态)
       ├─ Incremental Green/Red CST + Heading Slug + ReferenceIndex + Outline
       └─ Layered Diagnostics + QuickFix (全部锚定 BufferOffset)
                                │
        ├───────────────────────┴───────┬────────────────────┐
        ▼                               ▼                    ▼
pica-workbench (无 UI 依赖应用状态) Export Pipeline      CLI / Live Control Plane
  ├─ PaneState / Projection        CST → Pandoc JSON    status / open / ui / doc /
  ├─ Tabs / Splits / Find / Review AST (stdin) →        proposal / call / check /
  └─ Plugin Gating & Persistence   随包 Pandoc / Typst  format / search / export
        │
        ▼
pica-rune-ui (唯一桌面宿主：Rune + rune-kit 外围控件 + 滚动合并异步 Islands)
  ├─ 文档视图：精确 BufferOffset run 渲染、El::virtual_rows 虚拟化、无拖尾光标定位
  ├─ 异步 Islands：RaTeX 数学 / rune-mermaid / 本地图片与 SVG / Tree-sitter / 2D 表格 / hayro PDF
  └─ OpenCode 风格三层壳层：统一标题栏 / 分组 Activity Bar / 全高文件树 / 独立可调宽大纲栏 / 圆角文档舞台
```

## 架构铁律

1. **单一文本真相**：不可变 `Rope` 是编辑器唯一的持久化与运行时真相，系统不维护第二份独立可变文档树；`DocumentSession` 与窗格级 `PaneState` 分离，单实例 `DocumentRegistry` 保证同文件全局共享且多窗格选区实时偏移同步。
2. **单一语法事实**：全系统只有 `pica-markdown` 一套统一前端，同时驱动渲染编辑、源码高亮、块级与文档级诊断、工作区知识索引、统一 Pandoc 导出及 CLI/Agent 语义工具，禁止多套解析器并存（禁止启用 `rune-kit/markdown`、`pulldown-cmark` 等）。
3. **极简两套坐标**：核心层只存在 `BufferOffset`（UTF-8 字节偏移）与 `DisplayOffset` / `DisplayPoint`（视觉投影坐标）；不得跨层传递裸 `usize` 坐标；UTF-16 仅在平台 IME 边界经由 `Rope` 摘要 `O(log N)` 换算。
4. **全程无损与安全持久化**：一切合法 Markdown 都按 CST 规则原生渲染或原样展示，完整保留原始换行、空白与定界符；通过原子写入落盘 `Rope` 并结合外部变更监听、三方冲突对比与崩溃恢复保障文件安全。
5. **高性能虚拟化渲染与滚动期零冗余提交**：文档正文由 `pica-rune-ui` 直接基于 `DocumentSession` 与 CST run 构建（严禁使用 `rune::TextEdit` 正文镜像），大文档自动切换 `El::virtual_rows` 虚拟化；点击与选区直接按 block 的 `BufferOffset` run O(1) 命中并关闭光标跨行弹簧动画；LaTeX、Mermaid、本地图片/SVG 解码、Tree-sitter 高亮与 PDF 光栅化全部异步执行并在滚动窗口期合并提交，避免滚动掉帧与空闲帧自旋。
6. **诊断不污染语义、未闭合不级联炸屏**：采用“输入期容器感知自动配对（IME 组合态冻结）”与“损坏态严格规范 CST + 单点非级联诊断 + 多策略 QuickFix”的组合契约。
7. **AI 原生与安全受控**：`pica-cli` 通过当前用户本地 Unix IPC（`pica-ipc`）优先连接运行中的桌面工作台（桌面未运行时自动回退到同一 CST 的无头模式），配合 [`skills/pica/SKILL.md`](../skills/pica/SKILL.md) 暴露结构化语义操作与审阅队列；所有写操作强制 `expected_revision` 乐观锁、工作区路径沙箱与 `read_only` / `review_required` / `auto_apply` 三级权限。
8. **编译期强隔离**：整个 workspace 零 GPUI 依赖，仅 `pica-rune-ui` 与 `pica-desktop` 允许链接 Rune；核心应用状态归属无 UI 依赖的 `pica-workbench`。所有依赖边由 [ADR 0009](adr/0009-workspace-dependency-policy.zh-CN.md)、[ADR 0011](adr/0011-headless-workbench.zh-CN.md)、[ADR 0012](adr/0012-rune-experimental-host.zh-CN.md) 与 `scripts/check-boundaries.sh` 机械强制执行。PDF 是工作区只读资源，所有权见 [ADR 0003](adr/0003-pdf-notes.zh-CN.md)。

## 阅读顺序

0. [Pica 核心契约](core-contract.zh-CN.md)
   定义核心范围与核心不变量、全插件关闭后的回归要求、性能预算的当前实测值、插件接缝，以及按优先级排列的缺口清单与关闭标准。核心相关的改动先读本文。
1. [Rune 工作台架构与验收状态](rune-ui-wip.zh-CN.md)
   记录当前纯 Rune 桌面宿主（`pica-rune-ui` + `pica-desktop`）的模块分层、OpenCode 风格三层壳层、精确光标/点击定位、本地媒体与异步 Islands、CLI 控制面以及自动化视觉检查与真机验收项。
2. [原生 Markdown 编辑器目标架构](architecture.zh-CN.md)
   定义 Buffer-First 范式、`DocumentSession`/`PaneState` 与多窗格同步、`Rope`/`Transaction`/CoW Undo、`DisplayMap` 投影、WYSIWYG/IME/剪贴板/链接安全、分层诊断与 QuickFix、查找大纲、原子保存与统一 Pandoc 导出、可观测性及里程碑规划（文中早期 GPUI 视图细节现由 `pica-rune-ui` 实现承载）。
3. [Markdown 统一增量语法前端技术设计](markdown-frontend.zh-CN.md)
   定义 Span-based 无损 Lexer、Open-Container Stack 增量块解析、懒加载行内解析、Heading Slug、Frontmatter、`ReferenceIndex`、Green/Red CST 数据模型、分层诊断引擎与 Property Fuzz 验收矩阵。
4. [工作区与 AI-Native 语义控制面技术设计](mcp-server.zh-CN.md)
   定义轻量笔记工作台（`pica-workspace`、`DocumentRegistry`、文件树、全局搜索、双链索引）与 `pica-mcp` 语义工具内核（Live-Attached / Headless 双模式、乐观锁、人机审阅流与安全沙箱）。面向 CLI / Agent 的日常操作见 [`skills/pica/SKILL.md`](../skills/pica/SKILL.md)。
5. [可共享配置的 Markdown linter](markdown-lint.zh-CN.md)
   定义 `.pica-lint.toml`、默认 lint 规则及误报边界、统一诊断结果和 revision 保护的单项/批量修复。
6. [M1 诊断与性能验收记录](m1-acceptance.zh-CN.md)
   记录三层诊断的宿主边界、revision 回写、诊断缓存、持久根 `SumTree`、固定基准与尚未达到的 CST 内存预算。
7. [#129 全链路内存基线与派生缓存验收记录](memory-baseline.zh-CN.md)
   记录独立进程 RSS/VmHWM 与 Green 指标、根持久索引遍历、精确引用依赖、byte-weighted LRU 的真实对照，以及尚未达到的内存和超大块性能目标。
8. [M2 工作区索引与高度缓存验收记录](m2-acceptance.zh-CN.md)
   记录不可变工作区快照、全库 Outline/Frontmatter/Backlinks、CST 引用重命名、后台搜索过期保护、O(1) 宽度失效与固定合成基准。
9. [M3 统一导出与 Headless 语义内核验收记录](m3-acceptance.zh-CN.md)
   记录共享 Frontmatter/AST/Backlinks 接口、完整重命名审阅计划、Mermaid/主题/本地图片资源策略，以及真实 Pandoc 全格式、PDF 和语义工具导出验收。
10. [随包导出运行时：获取、固定、打包与验收](export-runtime.zh-CN.md)
    记录 Pandoc / Typst / Noto Sans SC 的清单固定、获取脚本、macOS 打包签名、体积与真实产物验收（#200）。
11. [M4 多 Pane 与工作台验收记录（历史 GPUI 基线）](m4-acceptance.zh-CN.md)
    记录 M4 阶段的共享 session / 独立 PaneState、投影缓存、诊断波浪线与 100k 行历史基线测量（UI 宿主现已全面迁移至 `pica-rune-ui`）。
12. [桌面发布、打包与更新检查](desktop-release.zh-CN.md)
    定义三平台产物布局、CLI 相对位置、校验和、可选签名/公证和用户主动触发的安全更新检查。
13. [Pica 能力状态](feature-status.zh-CN.md)
    面向用户的能力清单：已实装 / 部分实装 / 未实装 / Proposed / 未达性能目标 / 已知缺陷，带核对基线与维护规则；设置页 About 链接到此处。
14. [飞书云空间原生 Markdown 同步](lark-sync.zh-CN.md)
    定义无 UI 依赖的 `pica-lark`、官方 CLI 安全适配、可验证远端版本快照、Base/Local/Remote 三方合并、私有 Base/恢复存储与单事务 Rope 集成。
15. [架构治理记录](architecture-governance.zh-CN.md)
    记录代码职责、状态所有权、依赖图生成入口与治理任务池。
16. [协作与开发指南](../CONTRIBUTING.md)
    定义开发流程、Workspace 边界约束、验证门禁与 PR 检查矩阵。

## 架构决策记录（ADR）

- [ADR 0001：外围 UI 组件层（历史 GPUI 决策）](adr/0001-ui-component-layer.zh-CN.md) — **已由 ADR 0012 接替**：原用于约束 GPUI 阶段的组件门面边界；当前桌面端已全面迁移为 Rune + `rune-kit`（禁用 `markdown` feature），仍坚持“外围控件不得替代 Pica 正文内核”的核心原则。
- [ADR 0002：界面语言采用 rust-i18n 单一语言包](adr/0002-i18n.zh-CN.md) — **已接受**：语言包唯一存在于 `crates/pica-workbench/locales/ui.yml`；核心层只产出 `DiagnosticCode` + 结构化 `args` + 英文回退，译文在 UI 边界组装；`crates/pica-rune-ui/tests/i18n_keys.rs` 机械校验所有使用到的翻译键完整存在。
- [ADR 0003：PDF 作为工作区只读资源，与 Markdown 分屏并使用标准页码链接](adr/0003-pdf-notes.zh-CN.md) — **已接受**：无 UI 依赖的 `pica-pdf`（基于纯 Rust `hayro`），PDF 不进入 `Rope`；按需后台光栅化并保持宽度变化时的页内锚点；`[笔记](slides.pdf#page=3)` 是标准 Markdown 链接，可复用或自动创建相邻 PDF 窗格。
- [ADR 0004：音视频嵌入与本地播放器 Island](adr/0004-media-embeds.zh-CN.md) — **已接受**：`![说明](路径)` 为 embed，种类由内容探测决定，冲突降级为链接并给出 `VMD203`；在 Rune 宿主中由本地媒体解码与 `rune::Player` / `AudioClipPlayer` 承载；导出按格式 lowering。
- [ADR 0005：统一产品 ActionRegistry 与渐进迁移](adr/0005-action-registry.zh-CN.md) — **已接受**：封闭的产品动作元数据统一菜单、图标、右键、默认/用户键位和命令面板。
- [ADR 0007：工作区 Git（状态、diff、提交、拉取、推送）](adr/0007-workspace-git.zh-CN.md) — **已接受**：无 UI 依赖的 `pica-git`，调用系统 `git`（参数数组、环境白名单、超时与取消、单写者）；不保存或询问凭据；拉取仅 `--ff-only`，推送只执行已确认计划；Agent 无 Git 写工具。
- [ADR 0008：GitHub 账号（设备码登录、令牌存储、REST 客户端、askpass 桥）](adr/0008-github-account.zh-CN.md) — **已接受（#216）**：无 UI 依赖的 `pica-github`：设备码登录；令牌只存系统凭据库（不可用时仅内存）；REST 只访问 `github.com` 与 `api.github.com`，HTTPS、30 秒超时、1 MiB 上限，不跟随重定向、不保存 cookie。
- [ADR 0009：Cargo Workspace 依赖边界](adr/0009-workspace-dependency-policy.zh-CN.md) — **已接受**：Cargo 解析图用于检查生产、构建、测试依赖及所有目标平台的 UI 框架与 Markdown parser 隔离，由 `scripts/check-boundaries.sh` 机械校验。
- [ADR 0010：发布适配层（`pica-publish`）](adr/0010-publish-adapter-layer.zh-CN.md) — **已接受（#212 第二期）**：无 UI 依赖的 `pica-publish`，支持离线预览 → 只读计划 → 发布 → 回执、`.pica-publish/state.json` 状态映射与系统钥匙串凭据存储。
- [ADR 0011：无 UI 框架的 Workbench 应用核心](adr/0011-headless-workbench.zh-CN.md) — **已接受**：`pica-workbench` 持有应用状态、插件门控与纯状态转换，Rune 宿主只负责平台事件、副作用执行和呈现，禁止复制产品规则或引入第二正文真相。
- [ADR 0012：Rune 桌面宿主与固定上游](adr/0012-rune-experimental-host.zh-CN.md) — **已接受（现为唯一桌面宿主）**：Rune 与九项上游 patch 固定同一 revision；整个 workspace 禁止 GPUI，仅 `pica-rune-ui` 与 `pica-desktop` 可链接 Rune，正文继续使用 `DocumentSession`，禁止用 Rune `TextEdit` 或外部 Markdown parser 替代 Pica 内核。

## 设计提案（未验收）

- [RUNEUI 迁移设计记录](rune-ui-experiment.zh-CN.md) — **已完成主干切换**：记录从 GPUI 解耦 `pica-workbench` 到独立 Rune 宿主的演进路线；当前实现细节与验收状态见 [rune-ui-wip.zh-CN.md](rune-ui-wip.zh-CN.md)。
- [Pica 托管资源、统一链接与优雅降级设计提案](managed-assets.zh-CN.md) — **Proposed / 待验证**：候选的内容寻址 `AssetStore`、`pica://asset`、可选公网 HTTPS Provider 与自包含交换包方案。
- [Pica 独立媒体资源打开与播放技术设计](media-resources.zh-CN.md) — **Proposed / 待验证**：统一 Resource Open Router 与独立音视频/二进制回退方案（Rune 宿主已落地首版资源查看器）。
- [Pica 插件系统技术设计](plugin-system.zh-CN.md) — **Proposed / 待验证**（#157）：核心闭源、第三方 Wasm 插件生态的分层规划（当前 17 个内置官方插件已在 `pica-workbench` 中支持运行时启停门控）。

## 文档维护

- 调整数据流、模块所有权、坐标映射、增量边界或诊断策略时，必须先更新本目录设计文档，再落地代码。
- 严禁将临时妥协或过渡黑盒写回核心架构契约。
- 私有文档、截图、凭据和个人配置不得进入文档或测试 fixture。
