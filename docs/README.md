# Pica 技术设计文档

本目录定义 **Pica 原生 Markdown 编辑器的架构设计与核心规范**，所有代码实现与评审均以本目录为唯一技术蓝图。

文档中的“必须”“不得”为强架构约束，“可以”表示允许替换的实现策略。

## 核心架构一览

Pica 定位为 **轻量原生 Markdown 笔记工作台 + AI-Native 编辑内核**，采用 **Buffer-First + 增量无损 Green/Red CST + 统一投影管线（`DisplayMap`）+ 单一虚拟化直绘 GPUI 视图 + 内置 MCP Server** 架构：

```text
User Input / Key / Pointer / IME / Widget      External AI Agents (MCP)
        │                                               │
        ▼                                               ▼
Pure Command Layer (pica-editor)           pica-mcp (stdio / Local IPC)
  → atomic Transaction(origin: User)         → atomic Transaction(origin: Agent)
        │                                               │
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
PaneState (每窗格独立，自动同步偏移) Export Pipeline      MCP Resources / CLI
  ├─ DisplayMap (Live / Raw)      CST → Pandoc JSON    实时上下文 / 章节 /
  ├─ FindState / ScrollAnchor     AST (stdin) →        表格 / 诊断 / 审阅流
  └─ HeightSumTree / DirtyFlags   pandoc --from=json
        │
        ▼
BlockLayoutCache (LRU) + Async Sub-Renderers (LaTeX / Mermaid / Image / Tree-sitter)
        │
        ▼
Single GPUI EditorView + EditorCanvasElement (绕过 Taffy 正文直绘)
  ├─ GPU 分批绘制 (背景 / 选区 / 字形 / SVG / 波浪线 / 光标 / 滚动条)
  └─ 侧边栏工作区(文件树/搜索/大纲) + Viewport Islands (2D 表格 / Popover / Agent Diff)
```

## 架构铁律

1. **单一文本真相**：不可变 `Rope` 是编辑器唯一的持久化与运行时真相，系统不维护第二份独立可变文档树；`DocumentSession` 与窗格级 `PaneState` 分离，单实例 `DocumentRegistry` 保证同文件全局共享且多窗格选区实时偏移同步。
2. **单一语法事实**：全系统只有 `pica-markdown` 一套统一前端，同时驱动渲染编辑、源码高亮、块级与文档级诊断、工作区知识索引、统一 Pandoc 导出及 MCP 语义工具，禁止多套解析器并存。
3. **极简两套坐标**：核心层只存在 `BufferOffset`（UTF-8 字节偏移）与 `DisplayPoint`（视觉投影坐标）；UTF-16 严格限制在 OS IME 边界并通过 `Rope` 摘要 `O(log N)` 换算。
4. **全程无损与安全持久化**：一切合法 Markdown 都按 CST 规则原生渲染或原样展示，完整保留原始换行、空白与定界符；通过原子写入落盘 `Rope` 并结合外部变更监听与崩溃恢复保障文件安全。
5. **正文直绘与精确脏位**：正文视口通过单一 `EditorCanvasElement` 绕过 Taffy 直绘，配合 `DirtyFlags`、`BlockLayoutCache`、`HeightSumTree` + `ScrollAnchor` 补偿与全异步子渲染，确保 120fps 与零跳屏。
6. **诊断不污染语义、未闭合不级联炸屏**：采用“输入期容器感知自动配对（IME 组合态冻结）”与“损坏态严格规范 CST + 单点非级联诊断 + 多策略 QuickFix”的组合契约。
7. **AI 原生与安全受控**：内置 `pica-mcp` 支持 Live-Attached 与 Headless 双模式，所有写工具强制 `expected_revision` 乐观锁、工作区路径沙箱与 `read_only` / `review_required` / `auto_apply` 三级权限。
8. **编译期强隔离**：仅桌面宿主可链接 GPUI，允许的依赖方向由 [ADR 0009](adr/0009-workspace-dependency-policy.zh-CN.md) 和 `scripts/check-boundaries.sh` 执行。窗口外围组件通过 [ADR 0001](adr/0001-ui-component-layer.zh-CN.md) 定义的 `pica_ui::components` 门面接入。PDF 是工作区只读资源，所有权见 [ADR 0003](adr/0003-pdf-notes.zh-CN.md)。

## 阅读顺序

0. [Pica 核心契约](core-contract.zh-CN.md)
   定义核心范围与核心不变量、全插件关闭后的回归要求、性能预算的当前实测值、插件接缝，以及按优先级排列的缺口清单与关闭标准。核心相关的改动先读本文。
1. [原生 Markdown 编辑器目标架构](architecture.zh-CN.md)
   定义 Buffer-First 范式、`DocumentSession`/`PaneState` 与多窗格同步、`Rope`/`Transaction`/CoW Undo、`DisplayMap` 投影、WYSIWYG/IME/剪贴板/链接安全、`EditorCanvasElement` 直绘与 `DirtyFlags`/`ScrollAnchor`、分层诊断与 QuickFix、查找大纲、原子保存与统一 Pandoc 导出、可观测性及里程碑规划。
2. [Markdown 统一增量语法前端技术设计](markdown-frontend.zh-CN.md)
   定义 Span-based 无损 Lexer、Open-Container Stack 增量块解析、懒加载行内解析、Heading Slug、Frontmatter、`ReferenceIndex`、Green/Red CST 数据模型、分层诊断引擎与 Property Fuzz 验收矩阵。
3. [工作区与内置 MCP Server（AI-Native）技术设计](mcp-server.zh-CN.md)
   定义轻量笔记工作台（`pica-workspace`、`DocumentRegistry`、文件树、全局搜索、双链索引）与内置 `pica-mcp` Server（Live-Attached / Headless 双模式、Resources/Tools 契约、乐观锁、人机审阅流与安全沙箱）。面向用户的连接步骤、权限与平台矩阵见 [MCP 客户端配置指南](mcp-client.zh-CN.md)。
4. [可共享配置的 Markdown linter](markdown-lint.zh-CN.md)
   定义 `.pica-lint.toml`、默认 lint 规则及误报边界、统一诊断结果和 revision 保护的单项/批量修复。
5. [M1 诊断与性能验收记录](m1-acceptance.zh-CN.md)
   记录三层诊断的宿主边界、revision 回写、诊断缓存、持久根 `SumTree`、固定基准与尚未达到的 CST 内存预算。
6. [#129 全链路内存基线与派生缓存验收记录](memory-baseline.zh-CN.md)
   记录独立进程 RSS/VmHWM 与 Green 指标、根持久索引遍历、精确引用依赖、byte-weighted LRU 的真实对照，以及尚未达到的内存和超大块性能目标。
7. [M2 工作区索引与高度缓存验收记录](m2-acceptance.zh-CN.md)
   记录不可变工作区快照、全库 Outline/Frontmatter/Backlinks、CST 引用重命名、后台搜索过期保护、O(1) 宽度失效与固定合成基准。
8. [M3 统一导出与 Headless MCP 验收记录](m3-acceptance.zh-CN.md)
   记录共享 Frontmatter/AST/Backlinks 接口、完整重命名审阅计划、Mermaid/主题/本地图片资源策略，以及真实 Pandoc 全格式、PDF 和 MCP 导出验收。
9. [随包导出运行时：获取、固定、打包与验收](export-runtime.zh-CN.md)
   记录 Pandoc 3.14 / Typst 0.15.1 / Noto Sans SC 的清单固定、获取脚本、macOS 打包签名、体积与真实产物验收（#200）。
10. [M4 多 Pane 与直绘工作台验收记录](m4-acceptance.zh-CN.md)
   记录共享 session/独立 PaneState、投影缓存、诊断波浪线、可见块/可见行虚拟化、超长行防护和 100k 行实测；首屏 `<100 ms` 仍未达到。
11. [桌面发布、打包与更新检查](desktop-release.zh-CN.md)
    定义三平台产物布局、CLI 相对位置、校验和、可选签名/公证和用户主动触发的安全更新检查。
12. [Pica 能力状态](feature-status.zh-CN.md)
    面向用户的能力清单：已实装 / 部分实装 / 未实装 / Proposed / 未达性能目标 / 已知缺陷，带核对基线与维护规则；设置页 About 链接到此处。
13. [飞书云空间原生 Markdown 同步](lark-sync.zh-CN.md)
    定义无 GPUI 的 `pica-lark`、官方 CLI 安全适配、可验证远端版本快照、Base/Local/Remote 三方合并、私有 Base/恢复存储与单事务 Rope 集成；当前是核心垂直切片，原生 `.md` 的桌面 UI 和真实账户验收尚未完成（#183）；在线 Docx / 知识库的导入、同步和推送见第 12 节（#325）。
14. [架构治理记录](architecture-governance.zh-CN.md)
    记录代码职责、状态所有权、依赖图生成入口与治理任务池。
15. [协作与开发指南](../CONTRIBUTING.md)
    定义开发流程、Workspace 边界约束、验证门禁与 PR 检查矩阵。

## 架构决策记录（ADR）

- [ADR 0001：外围 UI 组件层采用 gpui-component 0.11（经 gpui-kit）](adr/0001-ui-component-layer.zh-CN.md) — **已接受**：`pica_ui::components` 门面是唯一可使用组件库的位置；组件只用于窗口壳，正文仍由单一 `EditorView` 直绘、`pica-markdown` 唯一解析；`Palette → Theme → ShellTheme → 组件主题` 单向派生；`clippy.toml`、边界扫描测试与 `scripts/check-boundaries.sh` 机械护栏。
- [ADR 0002：界面语言采用 rust-i18n 单一语言包](adr/0002-i18n.zh-CN.md) — **已接受**：语言包唯一存在于 `crates/pica-ui/locales/ui.yml`；`rust-i18n` 的进程级 locale 与组件库共享，一次 `set_locale` 同时切换两边并重建菜单；核心层只产出 `DiagnosticCode` + 结构化 `args` + 英文回退，译文在 `pica-ui` 组装；`tests/i18n_keys.rs` 机械校验“代码用到的键都存在”。
- [ADR 0003：PDF 作为工作区只读资源，与 Markdown 分屏并使用标准页码链接](adr/0003-pdf-notes.zh-CN.md) — **已接受**：新增无 GPUI 的 `pica-pdf`，PDF 不进入 `Rope`；连续滚动只光栅化可见页，宽度变化保持页内锚点；`[笔记](slides.pdf#page=3)` 是标准 Markdown 链接，可复用或自动创建相邻 PDF 窗格。
- [ADR 0004：音视频嵌入与本地播放器 Island](adr/0004-media-embeds.zh-CN.md) — **已接受**：`![说明](路径)` 为 embed，种类由内容探测决定，冲突降级为链接并给出 `VMD203`；`MediaBackend` trait，macOS 首发 AVFoundation，其他平台稳定占位；导出按格式 lowering。
- [ADR 0005：统一产品 ActionRegistry 与渐进迁移](adr/0005-action-registry.zh-CN.md) — **已接受**：封闭的产品动作元数据统一菜单、图标、右键、默认/用户键位和命令面板；明确文档/revision 目标、不可用状态与 key-context 冲突规则；#137 迁移 Export，#138 接入独立命令面板并登记 Insert Media、Settings 与 Source/Live，后续改键和新命令复用同一注册表。
- [ADR 0007：工作区 Git（状态、diff、提交、拉取、推送）](adr/0007-workspace-git.zh-CN.md) — **已接受**：新增无 GPUI 的 `pica-git`，调用系统 `git`（参数数组、环境白名单、超时与取消、单写者）；不保存或询问凭据；拉取仅 `--ff-only`，推送只执行已确认的计划，推送命令跟随设置页 Git 分类（`git push`，或 #222 的 `git send-pack`，够不着的传输在计划阶段拒绝、不退回 `git push`）；提交与拉取前先保存，拉取后走既有外部变更流程；Agent/MCP 无 Git 写工具。
- [ADR 0008：GitHub 账号（设备码登录、令牌存储、REST 客户端、askpass 桥）](adr/0008-github-account.zh-CN.md) — **已接受（#216）**：新增无 GPUI 的 `pica-github`：设备码登录；令牌只存系统凭据库（不可用时仅内存，并提示重启后需重新登录）；REST 只访问 `github.com` 与 `api.github.com`，HTTPS、30 秒超时、1 MiB 上限，不跟随重定向、不保存 cookie；UI 经 `AccountService` / `RepositoryService` 调用，`LiveGitHub` 为唯一真实后端；HTTPS 令牌只经 askpass 交给 git。
- [ADR 0010：发布适配层（`pica-publish`）](adr/0010-publish-adapter-layer.zh-CN.md) — **已接受（#212 第二期）**：无 GPUI 的 `pica-publish`，`PublishTarget`（能力、schema 生成设置表单、离线预览 → 只读计划 → 发布 → 回执、撤下）、注册表、`.pica-publish/state.json` 状态与笔记↔远端 ID 映射、`CredentialStore`（密钥只进钥匙串/内存）；Git 远端与 GitHub 文档站为首批适配器；桌面“发布”面板与统一向导。
- [ADR 0009：Cargo Workspace 依赖边界](adr/0009-workspace-dependency-policy.zh-CN.md) — **已接受**。Cargo 解析图用于检查生产、构建、测试依赖及所有目标平台的 GPUI 和 Markdown parser 隔离。
- [ADR 0011：无 UI 框架的 Workbench 应用核心](adr/0011-headless-workbench.zh-CN.md) — **RUNEUI 试验分支已接受**：`pica-workbench` 持有应用状态与纯状态转换，GPUI/Rune 宿主只负责平台事件、副作用执行和呈现，禁止复制产品规则或引入第二正文真相。
- [ADR 0012：RUNEUI 试验宿主与固定上游](adr/0012-rune-experimental-host.zh-CN.md) — **仅 RUNEUI 重写分支接受**：Rune 与九项上游 patch 固定同一 revision；只有 `pica-rune-ui` 可链接 Rune，正文继续使用 `DocumentSession`，禁止 Rune `TextEdit` 和第二 Markdown parser。

## 设计提案（未验收）

- [RUNEUI 试验：先解耦应用核心，再重写 UI 宿主](rune-ui-experiment.zh-CN.md) — **Experimental / R1**：R0 首批解耦已固定，Rune 宿主在独立重写分支验证真实工作区、标签、只读正文和 headless 测试；不采用 Rune `TextEdit` 或 Markdown parser 替代 Pica 内核。
- [Pica 托管资源、统一链接与优雅降级设计提案](managed-assets.zh-CN.md) — **Proposed / 待验证**：候选的内容寻址 `AssetStore`、`pica://asset`、可选公网 HTTPS Provider、Git 与协作职责划分、图片/音视频/交互代码降级、Pandoc 资源物化和自包含交换包。本文合入不代表对应格式或 API 已冻结，也不改变现有架构不变量。
- [Pica 独立媒体资源打开与播放技术设计](media-resources.zh-CN.md) — **Proposed / 待验证**：统一 Resource Open Router、按内容分类的独立音频/视频 `MediaView`、共享单文件 `PlayerController`、文本与二进制安全回退、标签/分屏/恢复生命周期，以及系统媒体后端、性能与安装包体积验收。本文合入不代表独立媒体打开或新平台播放已经实装。
- [Pica 插件系统技术设计](plugin-system.zh-CN.md) — **Proposed / 待验证**（#157）：核心闭源、插件生态公开的 A→B→C→D 分层路线（声明式扩展包、Wasm 插件与 TS/JS SDK、声明式原生视图的块/面板渲染器、网络/进程与插件市场）及 Obsidian 生态证据；版本化 WIT 协议、WebAssembly Component 运行时、单工作区事务与 capability 边界、快照与事件背压、主线程控制面和独立看门狗，以及逐调用性能归因、插件管理 UI 和故障注入验收。本文合入不代表插件 API 已冻结或功能已经实装。

## 文档维护

- 调整数据流、模块所有权、坐标映射、增量边界或诊断策略时，必须先更新本目录设计文档，再落地代码。
- 严禁将临时妥协或过渡黑盒写回核心架构契约。
- 私有文档、截图、凭据和个人配置不得进入文档或测试 fixture。
