# Pica 技术设计文档

本目录定义 **Pica 原生 Markdown 知识工作台的架构设计与核心规范**，所有实现与代码评审均以本目录和机械门禁脚本为准。

文档中「必须 / 不得」表示强架构约束，「可以」表示允许替换的实现方式。

## 核心架构一览

Pica 定位为 **纯本地、高性能原生 Markdown 工作台 + CLI-First AI 协作内核**，整个 Workspace 包含 **19 个严格单向分层的 Rust Crate**：

```text
用户键盘 / 鼠标 / IME / 触控板                AI Agent / 终端脚本（pica CLI + Skill）
            │                                                │
            ▼                                                ▼
  pica-editor 纯命令层                           pica-cli → pica-ipc（本地 IPC / 无头回退）
    → 原子 Transaction(User)                       → pica verify / Co-Pilot `pica ui` / pica-mcp → Transaction(Agent)
            │                                                │
            └───────────────────────┬────────────────────────┘
                                    ▼
      pica-workspace（WorkspaceSession & 单实例 DocumentRegistry）
        ├─ 文件夹工作区 / .gitignore 感知文件树 / 并行缓存诊断 / 全文与反向链接索引
        ├─ 统一分类隐藏媒体库 .pica-assets/{images,audio,video}/ + ledger.json 溯源
        └─ DocumentSession（跨分屏、跨窗口共享唯一文档真相）
             ├─ Rope + BufferMetadata（UTF-8 / UTF-16 / 行号 / CRLF / BOM）
             ├─ UndoHistory（O(1) CoW 快照 + saved_revision 精确脏态）
             ├─ Incremental Green/Red CST + TypesetDocument IR + ReferenceIndex + GlossaryIndex
             └─ 分层诊断 + QuickFix（全部锚定 BufferOffset）
                                    │
        ┌───────────────────────────┼───────────────────────────┐
        ▼                           ▼                           ▼
pica-workbench               pica-export / pica-publish     pica-sync / pica-lark
  (零 UI 依赖应用核心)          - IR / CST → Pandoc / Typst    - 内容寻址本地/S3/WebDAV
  - 标签/分屏/历史/审阅           → 随包 Pandoc / Typst          自动与手动去重备份
  - 18 个官方插件门控 & doctor   - 免 Pandoc 便携 Markdown      - 飞书原生 .md / Docx
  - ui_mirror & 任务注册表       - 静态站构建与内部 Git 发布       三方合并同步
  - ActionRegistry & i18n
        │
        ▼
pica-ui + pica-desktop（唯一 Rune GPU 桌面宿主）
  ├─ 键盘优先紧凑启动器（随手记 / 工作区 / 最近项目 / 单文件模式）与系统菜单栏常驻入口
  ├─ 三层壳层：统一标题栏标签 / 侧边栏文件树 / 独立大纲栏 / 圆角文档舞台 / 样式工坊
  ├─ 统一排版引擎（ResolvedPageRail / ResolvedLineRules）+ 直接块渲染 + El::virtual_rows + 异步富媒体 Islands
  └─ 三层粒度通知体系（中上方微提示 / 右下角聚合胶囊与告警 / 重构后带筛选任务中心 Tab）
```

## 架构铁律

1. **单一文本真相**：不可变 Copy-on-Write `Rope` 是唯一的运行时与落盘文本真相。同路径文件通过 `DocumentRegistry` 全局共享一个 `DocumentSession`，任何入口的修改都以原子 `Transaction` 广播到全部附加窗格。
2. **单一语法前端**：全产品共用 `pica-markdown` 一套无损增量 Green/Red CST，同时驱动三模态编辑、源码行号、诊断与 QuickFix、搜索/大纲/双链/词条、统一导出及 CLI 语义工具；严禁引入第二套 Markdown 解析器或正则预处理。
3. **强类型坐标与懒投影**：核心与渲染统一使用强类型 `BufferOffset`（UTF-8 字节偏移）配合按视口懒加载的 `ViewportProjection`，禁止跨层传递裸 `usize`；UTF-16 仅在系统 IME 边界按 `O(log N)` 摘要换算。
4. **全程无损与文件安全**：完整保留原始换行、BOM、空白与定界符；通过原子写盘、外部变更监听与三方冲突对比、用户数据目录隔离的本地历史快照与默认开启的 `pica-sync` 本地备份保障文档安全。
5. **高性能直接渲染与零自旋**：`pica-ui` 直接从 `DocumentSession` 与 CST run 构建 Rune 视图（严禁用 `rune::TextEdit` 镜像文档正文），大文档自动切换 `El::virtual_rows`；富媒体解码、公式与高亮异步执行并在滚动期合并提交；严禁在 `poll()` 中同步调用 `Waker` 引发主线程自旋。
6. **唯一信息源与按粒度分层**：瞬时单步反馈归屏幕中上方磨砂胶囊，长时间进度与告警归右下角，完整任务溯源归紧凑任务中心（带 `TaskActor` 标注与阅后自动清理）；同一状态不在多处重复堆叠。
7. **CLI-First 与受控 Agent 写入**：外部 AI 通过单一 `pica` CLI + [`skills/pica/SKILL.md`](../skills/pica/SKILL.md) 控制工作区（桌面在线优先直连本地 IPC，离线自动回退无头 CST）；默认 `inline-review` 行内审阅，强制 `--revision` 乐观锁与路径沙箱。
8. **严格编译期依赖隔离**：整个 Workspace 零 GPUI、强制 `unsafe_code = "forbid"`，仅 `pica-ui` 与 `pica-desktop` 可链接 Rune，`rune-kit` 禁用 `markdown` feature，核心与 `pica-workbench` 保持零 UI 依赖，全部由 `scripts/check-boundaries.sh` 自动强制守护。

## 阅读顺序

0. [核心契约与性能基线](core-contract.zh-CN.md) — 核心范围、核心不变量、当前性能实测与开放缺口（改动核心前必读）。
1. [系统架构设计](architecture.zh-CN.md) — 完整端到端架构：内核、工作区、Rune 桌面宿主、媒体库、备份、导出与 CLI 控制面。
2. [能力状态清单](feature-status.zh-CN.md) — 面向用户的真实能力总表（设置页「关于」直接链接至此）。
3. [Markdown 增量语法前端](markdown-frontend.zh-CN.md) — 无损 Lexer、`DialectFlags`、增量 Green/Red CST、诊断与 Fuzz 规范。
4. [工作区、CLI 控制面与 AI 语义内核](mcp-server.zh-CN.md) — `pica-workspace`、`pica-cli`、`pica-ipc` 与 `pica-mcp` 语义内核设计。
5. [Agent 审阅与多角色审批协议](mcp-reviewer-protocol.zh-CN.md) — `inline-review`、提案队列与多角色审批契约。
6. [统一媒体库与嵌入式备份设计](managed-assets.zh-CN.md) — `.pica-assets` 分类收纳、`ledger.json` 溯源、孤立清理与 `pica-sync` 备份同步。
7. [独立媒体与资源查看器设计](media-resources.zh-CN.md) — 非 Markdown 文本、图片、音视频与二进制资源的统一打开路由。
8. [官方插件与第三方插件体系设计](plugin-system.zh-CN.md) — 18 个内置官方插件机制与三层沙箱插件体系（含 `plugin_doctor` 体检）；深层协议见 [插件架构设计](plugin-architecture-design.zh-CN.md)。
9. [可共享配置的 Markdown Linter](markdown-lint.zh-CN.md) — `.pica-lint.toml`、`VML001–VML003` 规则与安全修复。
10. [静态站点导出与发布](static-site-export.zh-CN.md) — `pica export-site`、渲染缓存、隐藏范围与内部 Git / GitHub Pages 发布。
11. [随包导出运行时](export-runtime.zh-CN.md) — 随包 Pandoc / Typst / Noto Sans SC 的清单固定、打包与验收。
12. [飞书云空间原生 Markdown 同步](lark-sync.zh-CN.md) — `pica-lark` 的安全 CLI 适配、Docx 转换与三方合并。
13. [桌面发布、打包与更新检查](desktop-release.zh-CN.md) — 三平台安装包布局、校验和与安全更新检查（随 Linux/Windows 安装包附带）。
14. [编辑器交互偏好说明](editor-preferences.zh-CN.md) — 三模态、启动模式与编辑交互的设计取舍。
    - [UI 设计 · 知识库导航与内容组织](ui-design.zh-CN.md)（提案）— 从选区跨来源查找、回到上下文、并读及组织规则冲突处理。
15. [全链路内存基线与优化记录](memory-baseline.zh-CN.md)、[性能与内存三层基准](perf-memory-benchmark.zh-CN.md) 与[桌面回归](desktop-regression.zh-CN.md) — 无头核心内存实测、CST 按节点分解、P50/P95/P99 延迟基线与 `#419` 优化目标。
16. [架构治理记录](architecture-governance.zh-CN.md) — 模块状态所有权、改动入口速查表与治理任务池。
17. [强连通状态节点图设计规范](state-graph-design.zh-CN.md) — G1–G6 强连通子图（Tarjan SCC = 1）、`S1`–`S8` 数据真源权限矩阵、插件图契约与故障轨迹规范（`#563`）。
18. [核心语法覆盖清单](covered-grammar-manifest.zh-CN.md) — Layer 1 核心语法表、配置优先级与编辑语义矩阵（`#594`）；Rune 原生能力采用清单见 [Rune 原生能力](rune-native-capabilities.zh-CN.md)。
19. [规范 UI 控件矩阵](ui-action-matrix.zh-CN.md) 与 [UI 审计指南](ui-audit.zh-CN.md) — 8 大区域控件镜像、`H7`–`H9` 人体工学与 `T1`–`T4` 瞬态帧审计。
20. [v1.1.0 发布说明](releases/v1.1.0.md) 与[协作与开发指南](../CONTRIBUTING.md) — 最新版本变更汇总、Workspace 红线、改动检查矩阵与 PR 规范。

## 历史文档说明

旧 GPUI 版本的源码、早期 ADR 与历史验收记录完整归档于分支 `archive/main-gpui`（标签 `archive-gpui-main`）。`main` 分支不再单独维护重复的 ADR 文件，所有架构约束与安全边界直接写在上述主文档中，并由脚本与测试机械守护。
