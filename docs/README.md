# Pica 技术设计文档

本目录定义 **Pica 原生 Markdown 知识工作台的架构设计、核心契约与决策记录**，所有实现与代码评审均以本目录为准。

文档中「必须 / 不得」表示强架构约束，「可以」表示允许替换的实现方式。

## 核心架构一览

Pica 定位为 **纯本地、高性能原生 Markdown 工作台 + CLI-First AI 协作内核**，整个 Workspace 包含 **20 个严格单向分层的 Rust Crate**：

```text
用户键盘 / 鼠标 / IME / 触控板                AI Agent / 终端脚本（pica CLI + Skill）
            │                                                │
            ▼                                                ▼
  pica-editor 纯命令层                           pica-cli → pica-ipc（本地 IPC / 无头回退）
    → 原子 Transaction(User)                       → pica-mcp 语义内核 → Transaction(Agent)
            │                                                │
            └───────────────────────┬────────────────────────┘
                                    ▼
      pica-workspace（WorkspaceSession & 单实例 DocumentRegistry）
        ├─ 文件夹工作区 / .gitignore 感知文件树 / 全文与结构化搜索 / 反向链接索引
        ├─ 统一分类隐藏媒体库 .pica-assets/{images,audio,video}/ + ledger.json 溯源
        └─ DocumentSession（跨分屏、跨窗口共享唯一文档真相）
             ├─ Rope + BufferMetadata（UTF-8 / UTF-16 / 行号 / CRLF / BOM）
             ├─ UndoHistory（O(1) CoW 快照 + saved_revision 精确脏态）
             ├─ Incremental Green/Red CST + Slug + ReferenceIndex + GlossaryIndex
             └─ 分层诊断 + QuickFix（全部锚定 BufferOffset）
                                    │
        ┌───────────────────────────┼───────────────────────────┐
        ▼                           ▼                           ▼
pica-workbench               pica-export / pica-publish     pica-sync / pica-lark
  (零 UI 依赖应用核心)          - CST → Pandoc JSON AST        - 内容寻址本地/S3/WebDAV
  - 标签/分屏/历史/审阅           → 随包 Pandoc / Typst          自动与手动去重备份
  - 16 个官方插件门控           - 免 Pandoc 便携 Markdown      - 飞书原生 .md / Docx
  - 任务注册表与 TaskActor      - 静态站构建与内部 Git 发布       三方合并同步
  - ActionRegistry & i18n
        │
        ▼
pica-ui + pica-desktop（唯一 Rune GPU 桌面宿主）
  ├─ 键盘优先紧凑启动器（随手记 / 工作区 / 最近项目 / 单文件模式）与系统菜单栏常驻入口
  ├─ 三层壳层：统一标题栏标签 / 侧边栏文件树 / 独立大纲栏 / 圆角文档舞台 / 样式工坊
  ├─ 排版引擎 DocumentStyleSheet + 直接块渲染 + El::virtual_rows + 异步富媒体 Islands
  └─ 三层粒度通知体系（中上方微提示 / 右下角实时进度与告警 / 紧凑带执行方任务中心）
```

## 架构铁律

1. **单一文本真相**：不可变 Copy-on-Write `Rope` 是唯一的运行时与落盘文本真相。同路径文件通过 `DocumentRegistry` 全局共享一个 `DocumentSession`，任何入口的修改都以原子 `Transaction` 广播到全部附加窗格。
2. **单一语法前端**：全产品共用 `pica-markdown` 一套无损增量 Green/Red CST，同时驱动三模态编辑、源码行号、诊断与 QuickFix、搜索/大纲/双链/词条、统一导出及 CLI 语义工具；严禁引入第二套 Markdown 解析器或正则预处理。
3. **清晰的两套坐标**：核心层只使用强类型 `BufferOffset`（UTF-8 字节偏移）与 `DisplayOffset` / `DisplayPoint`（投影显示坐标），禁止跨层传递裸 `usize`；UTF-16 仅在系统 IME 边界按 `O(log N)` 摘要换算。
4. **全程无损与文件安全**：完整保留原始换行、BOM、空白与定界符；通过原子写盘、外部变更监听与三方冲突对比、用户数据目录隔离的本地历史快照与默认开启的 `pica-sync` 本地备份保障文档安全。
5. **高性能直接渲染与零自旋**：`pica-ui` 直接从 `DocumentSession` 与 CST run 构建 Rune 视图（严禁用 `rune::TextEdit` 镜像文档正文），大文档自动切换 `El::virtual_rows`；富媒体解码、公式与高亮异步执行并在滚动期合并提交；严禁在 `poll()` 中同步调用 `Waker` 引发主线程自旋。
6. **唯一信息源与按粒度分层**：瞬时单步反馈归屏幕中上方磨砂胶囊，长时间进度与告警归右下角，完整任务溯源归紧凑任务中心（带 `TaskActor` 标注与阅后自动清理）；同一状态不在多处重复堆叠。
7. **CLI-First 与受控 Agent 写入**：外部 AI 通过单一 `pica` CLI + [`skills/pica/SKILL.md`](../skills/pica/SKILL.md) 控制工作区（桌面在线优先直连本地 IPC，离线自动回退无头 CST）；默认 `inline-review` 行内审阅，强制 `--revision` 乐观锁与路径沙箱。
8. **严格编译期依赖隔离**：整个 Workspace 零 GPUI、强制 `unsafe_code = "forbid"`，仅 `pica-ui` 与 `pica-desktop` 可链接 Rune，`rune-kit` 禁用 `markdown` feature，核心与 `pica-workbench` 保持零 UI 依赖。以上由 [ADR 0009](adr/0009-workspace-dependency-policy.zh-CN.md)、[ADR 0011](adr/0011-headless-workbench.zh-CN.md)、[ADR 0012](adr/0012-rune-experimental-host.zh-CN.md) 与 `scripts/check-boundaries.sh` 自动强制守护。

## 阅读顺序

0. [核心契约与性能基线](core-contract.zh-CN.md) — 核心范围、核心不变量、当前性能实测与开放缺口（改动核心前必读）。
1. [系统架构设计](architecture.zh-CN.md) — 完整端到端架构：内核、工作区、Rune 桌面宿主、媒体库、备份、导出与 CLI 控制面。
2. [能力状态清单](feature-status.zh-CN.md) — 面向用户的真实能力总表（设置页「关于」直接链接至此）。
3. [Markdown 增量语法前端](markdown-frontend.zh-CN.md) — 无损 Lexer、`DialectFlags`、增量 Green/Red CST、诊断与 Fuzz 规范。
4. [工作区、CLI 控制面与 AI 语义内核](mcp-server.zh-CN.md) — `pica-workspace`、`pica-cli`、`pica-ipc` 与 `pica-mcp` 语义内核设计。
5. [Agent 审阅与多角色审批协议](mcp-reviewer-protocol.zh-CN.md) — `inline-review`、提案队列与多角色审批契约。
6. [统一媒体库与嵌入式备份设计](managed-assets.zh-CN.md) — `.pica-assets` 分类收纳、`ledger.json` 溯源、孤立清理与 `pica-sync` 备份同步。
7. [独立媒体与资源查看器设计](media-resources.zh-CN.md) — 非 Markdown 文本、图片、音视频与二进制资源的统一打开路由。
8. [官方插件与第三方插件体系设计](plugin-system.zh-CN.md) — 16 个内置官方插件机制与下一代三层沙箱插件规划（`#422`）。
9. [可共享配置的 Markdown Linter](markdown-lint.zh-CN.md) — `.pica-lint.toml`、`VML001–VML003` 规则与安全修复。
10. [静态站点导出与发布](static-site-export.zh-CN.md) — `pica export-site`、渲染缓存、隐藏范围与内部 Git / GitHub Pages 发布。
11. [随包导出运行时](export-runtime.zh-CN.md) — 随包 Pandoc / Typst / Noto Sans SC 的清单固定、打包与验收。
12. [飞书云空间原生 Markdown 同步](lark-sync.zh-CN.md) — `pica-lark` 的安全 CLI 适配、Docx 转换与三方合并。
13. [桌面发布、打包与更新检查](desktop-release.zh-CN.md) — 三平台安装包布局、校验和与安全更新检查（随 Linux/Windows 安装包附带）。
14. [编辑器交互偏好说明](editor-preferences.zh-CN.md) — 三模态、启动模式与编辑交互的设计取舍。
15. [全链路内存基线与优化记录](memory-baseline.zh-CN.md) — 无头核心内存实测、CST 按节点分解与 `#419` 优化目标。
16. [架构治理记录](architecture-governance.zh-CN.md) — 模块状态所有权、改动入口速查表与治理任务池。
17. [协作与开发指南](../CONTRIBUTING.md) — Workspace 红线、改动检查矩阵与 PR 规范。

## 架构决策记录（ADR）

| ADR | 状态 | 摘要 |
| --- | --- | --- |
| [ADR 0001：外围 UI 组件层](adr/0001-ui-component-layer.zh-CN.md) | 历史（由 ADR 0012 接替） | 早期 GPUI 阶段的组件边界决策；“外围控件不得替代正文内核”的原则在 Rune 下继续有效 |
| [ADR 0002：界面多语言单一语言包](adr/0002-i18n.zh-CN.md) | 已接受 | 唯一语言包位于 `crates/pica-workbench/locales/ui.yml`；核心只发结构化诊断码与参数，`crates/pica-ui/tests/i18n_keys.rs` 强制校验 |
| [ADR 0003：PDF 作为工作区只读资源](adr/0003-pdf-notes.zh-CN.md) | 已接受 | `pica-pdf`（纯 Rust `hayro`）独立于 `Rope`，支持分屏、缩放、页码链接 `#page=N`、文本选择与搜索 |
| [ADR 0004：音视频嵌入与本地媒体播放](adr/0004-media-embeds.zh-CN.md) | 已接受 | `![说明](路径)` 由 `pica-media` 内容探测分类，冲突报 `VMD203`；Rune 宿主用跨平台 `rune::Player` / `AudioClipPlayer` 播放，全仓库零 `unsafe` |
| [ADR 0005：统一 ActionRegistry](adr/0005-action-registry.zh-CN.md) | 已接受 | 封闭动作注册表统一菜单、右键、快捷键与命令面板 |
| [ADR 0006：随包导出运行时](adr/0006-bundled-export-runtime.zh-CN.md) | 已接受 | 随包固定 Pandoc / Typst / Noto Sans SC，不提供运行期下载；便携 Markdown 导出走纯 Rust CST |
| [ADR 0007：工作区 Git 能力边界](adr/0007-workspace-git.zh-CN.md) | 部分接替 | 面向用户的 Git 面板已移除并由 `pica-sync` 取代；`pica-git` 保留为站点发布专用内部引擎，安全规则不变 |
| [ADR 0008：GitHub 账号与凭据边界](adr/0008-github-account.zh-CN.md) | 已接受 | 设备码登录、系统钥匙串存储、严格域名白名单（`github.com` / `api.github.com`）与 `PICA_GIT_ASKPASS` 桥 |
| [ADR 0009：Cargo Workspace 依赖边界](adr/0009-workspace-dependency-policy.zh-CN.md) | 已接受 | 20-Crate 单向依赖图、零 GPUI、零外部 Markdown 解析器与 Rune 隔离策略，由 `scripts/check-boundaries.sh` 守护 |
| [ADR 0010：发布适配层（`pica-publish`）](adr/0010-publish-adapter-layer.zh-CN.md) | 已接受 | 离线预览 → 只读计划 → 发布 → `.pica-publish/state.json` 映射的统一发布接口 |
| [ADR 0011：无 UI 框架的应用核心](adr/0011-headless-workbench.zh-CN.md) | 已接受 | `pica-workbench` 承载纯应用状态、16 插件门控、任务注册表与动作元数据，完全隔离 UI 框架 |
| [ADR 0012：Rune 桌面宿主与固定上游](adr/0012-rune-experimental-host.zh-CN.md) | 已接受（唯一桌面宿主） | Rune 及 9 项上游 patch 固定单一 revision，成为正式 `pica-ui`；全仓库彻底移除 GPUI |

## 历史文档说明

旧 GPUI 版本的源码与历史验收记录完整归档于分支 `archive/main-gpui`（标签 `archive-gpui-main`），`main` 分支文档仅保留当前有效的设计契约与演进记录。
